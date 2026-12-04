// The Lab-level leaderboard: models by average score
// across the terminal runs, best first — the panel's headline answer, above
// the sections and first in the jump nav.

import { describe, it, expect, beforeEach } from "vitest";
import { state, parse } from "../../test/_harness.js";
import { benchmarkPanel, renderChat } from "../../render.js";
// The drill-down click rides the delegated document-level listener —
// importing actions.js wires it (the definition.test.js pattern).
import "../../actions.js";
import { leaderboardRows } from "./leaderboard.js";

function run(n, { model = "deepseek-flash", score = null, passed = 0, failed = 0, status = "finished" } = {}) {
  return {
    run_id: `run-${n}`,
    benchmark_id: "ox14",
    status,
    score,
    passed,
    failed,
    task_runs: [{ task_run_id: `${n}:t`, task_id: "ox14:t", model, passed: passed > failed }],
  };
}

describe("leaderboardRows — the aggregation", () => {
  it("groups by the run's model fact and sums the cell totals", () => {
    const rows = leaderboardRows([
      run(1, { score: 1.0, passed: 4, failed: 0 }),
      run(2, { score: 0.5, passed: 2, failed: 2 }),
    ]);
    expect(rows).toHaveLength(1);
    expect(rows[0].model).toBe("deepseek-flash");
    expect(rows[0].runs).toBe(2);
    expect(rows[0].passed).toBe(6);
    expect(rows[0].failed).toBe(2);
    expect(rows[0].avgScore).toBe(75);
  });

  it("sorts best average first, unscored last", () => {
    const rows = leaderboardRows([
      run(1, { model: "slow-model", score: 0.25 }),
      run(2, { model: "fast-model", score: 0.9 }),
      run(3, { model: "unscored-model", score: null }),
    ]);
    expect(rows.map((r) => r.model)).toEqual(["fast-model", "slow-model", "unscored-model"]);
    expect(rows[2].avgScore).toBeNull();
  });

  it("skips running and queued runs — the queue owns those", () => {
    const rows = leaderboardRows([
      run(1, { score: 0.5 }),
      run(2, { status: "running", score: 0.0 }),
      run(3, { status: "queued", score: 0.0 }),
    ]);
    expect(rows).toHaveLength(1);
    expect(rows[0].runs).toBe(1);
  });

  it("notes partial scoring instead of pretending the average is whole", () => {
    const rows = leaderboardRows([
      run(1, { score: 0.8 }),
      run(2, { score: null }),
    ]);
    expect(rows[0].scoredRuns).toBe(1);
    expect(rows[0].runs).toBe(2);
  });

  it("falls back to the target agents, then Auto, when no cell has a model", () => {
    const noModel = { run_id: "r", benchmark_id: "ox14", status: "finished", target_agents: ["gpt5"], task_runs: [] };
    const nothing = { run_id: "r2", benchmark_id: "ox14", status: "finished", task_runs: [] };
    const rows = leaderboardRows([noModel, nothing]);
    expect(rows.map((r) => r.model)).toEqual(["gpt5", "Auto"]);
  });
});

describe("the leaderboard in the Lab panel", () => {
  beforeEach(() => {
    state.hiddenBenchmarkRunIds = new Set();
    state.showHiddenBenchmarkRuns = false;
    state.showOlderBenchmarkRuns = false;
    state.comparisonRunIds = [];
    state.labSearch = "";
    state.labLeaderboardBenchmark = null;
    state.centerTab = "benchmarks";
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "ox14", name: "OxMark 14", tasks: [{ task_id: "ox14:t" }] }],
      runs: [],
    };
  });

  it("renders last, under the definitions and runs, when runs exist", () => {
    state.benchmarkResults.runs = [
      run(1, { model: "fast-model", score: 0.9 }),
      run(2, { model: "slow-model", score: 0.3 }),
    ];
    const node = parse(benchmarkPanel());
    const sections = [...node.querySelectorAll("section[id]")].map((s) => s.id);
    // Definitions first (the suites the tab exists to run), leaderboard last
    // (a derived average, not the operator's entry point).
    expect(sections[0]).toBe("lab-definitions");
    expect(sections[sections.length - 1]).toBe("lab-leaderboard");
    const chips = [...node.querySelectorAll(".lab-jump button")].map((b) => b.getAttribute("data-target"));
    expect(chips[chips.length - 1]).toBe("lab-leaderboard");
    // Best first, with the model's facts beside it; the wrapper (not the
    // Button) carries role=listitem.
    const rows = [...node.querySelectorAll(".leaderboard-row .leaderboard-model")].map((m) => m.textContent);
    expect(rows).toEqual(["fast-model", "slow-model"]);
    const item = node.querySelector(".leaderboard-list > [role='listitem']");
    expect(item.getAttribute("role")).toBe("listitem");
    expect(item.querySelector("button.leaderboard-row")).not.toBeNull();
  });

  it("is absent — section and chip — when there are no runs", () => {
    const node = parse(benchmarkPanel());
    expect(node.querySelector("#lab-leaderboard")).toBeNull();
    expect(node.querySelector('[data-target="lab-leaderboard"]')).toBeNull();
  });

  it("follows the Lab filter like every other section", () => {
    state.benchmarkResults.runs = [
      { ...run(1, { model: "fast-model", score: 0.9 }), benchmark_id: "ox14" },
      { ...run(2, { model: "other-model", score: 0.1 }), benchmark_id: "weblit", label: "websuite" },
    ];
    state.benchmarkResults.benchmarks.push({ benchmark_id: "weblit", name: "Web lit", tasks: [] });
    state.labSearch = "websuite";
    const node = parse(benchmarkPanel());
    const models = [...node.querySelectorAll(".leaderboard-row .leaderboard-model")].map((m) => m.textContent);
    expect(models).toEqual(["other-model"]);
  });

  it("clicking a row filters the Lab to that model", () => {
    // The leaderboard names the best model; the click must CARRY that into
    // the Lab's own filter (the search input's value), so Recent runs
    // narrows and the operator sees — and can clear — what narrowed.
    state.benchmarkResults.runs = [
      run(1, { model: "fast-model", score: 0.9 }),
      run(2, { model: "slow-model", score: 0.3 }),
    ];
    // Mount through renderChat so the delegated document listener sees the
    // click (parse alone yields a detached fragment).
    state.centerTab = "benchmarks";
    renderChat();
    const row = document.querySelector('[data-action="filter-lab-model"]');
    expect(row).not.toBeNull();
    expect(row.dataset.model).toBe("fast-model");
    row.click();
    expect(state.labSearch).toBe("fast-model");
    const models = [...document.querySelectorAll(".leaderboard-row .leaderboard-model")].map((m) => m.textContent);
    expect(models).toEqual(["fast-model"]);
  });

  it("a model's runs match the filter by their model fact", () => {
    // The run card and comparison name the model; the lab filter must find a
    // run BY its model too, or the leaderboard's drill-down narrows to
    // nothing.
    state.benchmarkResults.runs = [
      run(1, { model: "deepseek-flash", score: 0.9 }),
      run(2, { model: "claude-4", score: 0.4 }),
    ];
    state.labSearch = "deepseek";
    const node = parse(benchmarkPanel());
    const models = [...node.querySelectorAll(".leaderboard-row .leaderboard-model")].map((m) => m.textContent);
    expect(models).toEqual(["deepseek-flash"]);
  });

  it("announces each row as a parsed sentence, not a text blob", () => {
    // The row button's content reads rank+model+facts+score as one mash;
    // the aria-label parses it so screen readers hear the answer, not the
    // layout.
    state.benchmarkResults.runs = [
      run(1, { model: "fast-model", score: 0.9, passed: 13, failed: 1 }),
    ];
    state.centerTab = "benchmarks";
    renderChat();
    const row = document.querySelector('[data-action="filter-lab-model"]');
    expect(row.getAttribute("aria-label")).toBe(
      "Rank 1: fast-model — average 90%, 1 run, 13 passed, 1 failed",
    );
  });

  it("opens pinned to the most recently run suite, not the cross-suite mash", () => {
    // An average across suites ranks nothing: a 90% on an easy suite would
    // outscore a 40% on a hard one. With no explicit pick, the board shows
    // the newest suite's runs and presses that suite's chip.
    state.benchmarkResults.benchmarks.push({ benchmark_id: "weblit", name: "Web lit", tasks: [] });
    state.benchmarkResults.runs = [
      { ...run(1, { model: "suite-a-model", score: 0.9 }), updated_at: "2026-01-01T00:00:00Z" },
      { ...run(2, { model: "suite-b-model", score: 0.5 }), benchmark_id: "weblit", updated_at: "2026-01-02T00:00:00Z" },
    ];
    const node = parse(benchmarkPanel());
    const pressed = [...node.querySelectorAll(".leaderboard-scope button")]
      .filter((b) => b.getAttribute("aria-pressed") === "true")
      .map((b) => b.textContent);
    expect(pressed).toEqual(["Web lit"]);
    const models = [...node.querySelectorAll(".leaderboard-row .leaderboard-model")].map((m) => m.textContent);
    expect(models).toEqual(["suite-b-model"]);
  });

  it("the scope switch pins the board to one suite; All suites restores the combined view", () => {
    state.benchmarkResults.benchmarks.push({ benchmark_id: "weblit", name: "Web lit", tasks: [] });
    state.benchmarkResults.runs = [
      { ...run(1, { model: "suite-a-model", score: 0.9 }), updated_at: "2026-01-01T00:00:00Z" },
      { ...run(2, { model: "suite-b-model", score: 0.5 }), benchmark_id: "weblit", updated_at: "2026-01-02T00:00:00Z" },
    ];
    state.centerTab = "benchmarks";
    renderChat();
    document.querySelector('.leaderboard-scope button[data-benchmark="ox14"]').click();
    expect(state.labLeaderboardBenchmark).toBe("ox14");
    let models = [...document.querySelectorAll(".leaderboard-row .leaderboard-model")].map((m) => m.textContent);
    expect(models).toEqual(["suite-a-model"]);
    document.querySelector('.leaderboard-scope button[data-benchmark=""]').click();
    expect(state.labLeaderboardBenchmark).toBe("");
    models = [...document.querySelectorAll(".leaderboard-row .leaderboard-model")].map((m) => m.textContent);
    expect(models).toEqual(["suite-a-model", "suite-b-model"]);
  });

  it("a pick hidden by the Lab filter parks the board on All until the suite returns", () => {
    // The chip row only shows suites the filter lets through, so a picked
    // suite that filters out must not leave the board on a dead pick — it
    // parks on All suites, and the pick resumes when the suite returns.
    state.benchmarkResults.benchmarks.push(
      { benchmark_id: "weblit", name: "Web lit", tasks: [] },
      { benchmark_id: "pylint", name: "Python lint", tasks: [] },
    );
    state.benchmarkResults.runs = [
      { ...run(1, { model: "suite-a-model", score: 0.9 }), updated_at: "2026-01-01T00:00:00Z" },
      { ...run(2, { model: "other-model", score: 0.5 }), benchmark_id: "weblit", updated_at: "2026-01-02T00:00:00Z" },
      { ...run(3, { model: "suite-c-model", score: 0.2 }), benchmark_id: "pylint", updated_at: "2026-01-03T00:00:00Z" },
    ];
    state.labLeaderboardBenchmark = "weblit";
    state.labSearch = "suite";
    let node = parse(benchmarkPanel());
    expect(node.querySelector('.leaderboard-scope button[data-benchmark="weblit"]')).toBeNull();
    let pressed = [...node.querySelectorAll('.leaderboard-scope button[aria-pressed="true"]')].map((b) => b.textContent);
    expect(pressed).toEqual(["All suites"]);
    const models = [...node.querySelectorAll(".leaderboard-row .leaderboard-model")].map((m) => m.textContent);
    expect(models).toEqual(["suite-a-model", "suite-c-model"]);
    state.labSearch = "";
    node = parse(benchmarkPanel());
    pressed = [...node.querySelectorAll('.leaderboard-scope button[aria-pressed="true"]')].map((b) => b.textContent);
    expect(pressed).toEqual(["Web lit"]);
  });
});
