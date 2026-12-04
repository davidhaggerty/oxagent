// Tests for the run-comparison table (render/benchmarks/comparison.js):
//   - a wide table scrolls inside a .comparison-scroll wrapper (not the whole
//     transcript), with the task-name column sticky
//   - the table has an accessible name (aria-label)
//   - pass/fail cells carry an aria-label ("passed"/"failed")
//   - a run missing from the selection shows an inline not-available notice

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat, SAMPLE_RUN } from "../../test/_harness.js";
import { renderComparisonView } from "../../render.js";
// The toggle test dispatches a real click, handled by the document-level
// listener in actions.js — importing it here wires the listener (the
// definition.test.js pattern).
import "../../actions.js";

beforeEach(() => {
  state.comparisonRunIds = [];
  state.comparisonDiffOnly = false;
  state.benchmarkResults = { benchmarks: [], runs: [] };
  state.centerTab = "benchmarks";
  // The comparison renders as a chat-pane subpage: renderChat() repaints it
  // only when viewMode says comparison (the diff-toggle click test relies
  // on that path).
  state.viewMode = "comparison";
  // No manual chat clear here: patch() keeps per-root bookkeeping, and
  // wiping the DOM outside a patch desyncs the identical-HTML fast path —
  // the next render with unchanged markup skips, leaving the cleared
  // container empty. Differing markup morphs cleanly, which is the
  // Isolation these tests actually need.
});

describe("renderComparisonView — task-by-task table", () => {
  it("marks a human-review cell awaiting an operator, never as a failure", () => {
    state.comparisonRunIds = ["r-review"];
    state.benchmarkResults = {
      benchmarks: [],
      runs: [
        {
          ...SAMPLE_RUN,
          run_id: "r-review",
          benchmark_id: "visual-voxel",
          task_runs: [
            { task_id: "pagoda_five_tier", passed: false, review_state: "pending" },
            { task_id: "pagoda_nine_tier", passed: true, review_state: "pass", review_note: "nice" },
          ],
        },
      ],
    };
    renderComparisonView();
    const cells = chat.querySelectorAll("td.review");
    expect(cells.length).toBe(1);
    expect(cells[0].getAttribute("aria-label")).toBe("awaiting your review");
    // The pending cell must not read as a scored failure.
    expect(chat.querySelectorAll("td.failed, td.mismatch, td.error").length).toBe(0);
  });

  it("wraps the table in a scroll container with a sticky task column", () => {
    state.comparisonRunIds = ["a1", "a2"];
    state.benchmarkResults = {
      benchmarks: [],
      runs: [
        {
          ...SAMPLE_RUN,
          run_id: "a1",
          benchmark_id: "suite-a",
          task_runs: [{ task_id: "t1", passed: true }],
        },
        {
          ...SAMPLE_RUN,
          run_id: "a2",
          benchmark_id: "suite-a",
          task_runs: [{ task_id: "t1", passed: false }],
        },
      ],
    };
    renderComparisonView();
    const scroll = chat.querySelector(".comparison-scroll");
    expect(scroll).not.toBeNull();
    const table = scroll.querySelector("table.comparison-table");
    expect(table).not.toBeNull();
    // The task-name column carries .comparison-task-col, which the CSS pins
    // with position:sticky (happy-dom can't compute external styles, so we
    // assert the class contract instead of the computed style).
    const taskCell = table.querySelector("td.comparison-task-col");
    expect(taskCell).not.toBeNull();
    expect(taskCell.textContent).toContain("t1");
  });

  it("gives the table an accessible name and labels pass/fail cells", () => {
    state.comparisonRunIds = ["a1"];
    state.benchmarkResults = {
      benchmarks: [],
      runs: [
        {
          ...SAMPLE_RUN,
          run_id: "a1",
          benchmark_id: "suite-a",
          task_runs: [
            { task_id: "t1", passed: true },
            { task_id: "t2", passed: false, failure_category: "timeout" },
          ],
        },
      ],
    };
    renderComparisonView();
    const table = chat.querySelector(".comparison-table");
    expect(table.getAttribute("aria-label")).toBe("Run comparison, task by task");
    // Each run cell (skipping the sticky task-name column) carries an
    // aria-label naming its outcome.
    const ariaCells = [...table.querySelectorAll("tbody tr:not(.summary-row) td[aria-label]")];
    expect(ariaCells.map((td) => td.getAttribute("aria-label"))).toEqual(["passed", "timeout"]);
  });

  it("shows an inline notice when the selected runs no longer exist", () => {
    state.comparisonRunIds = ["gone"];
    state.benchmarkResults = { benchmarks: [], runs: [] };
    renderComparisonView();
    expect(state.comparisonRunIds).toEqual([]);
    expect(chat.textContent).toMatch(/no longer available/i);
  });

  it("distinguishes an empty selection from a deleted one", () => {
    // No runs were ever selected: the notice must say how to compare, not claim
    // the (nonexistent) selection "may have been deleted".
    state.comparisonRunIds = [];
    state.benchmarkResults = { benchmarks: [], runs: [] };
    renderComparisonView();
    expect(chat.textContent).toMatch(/select two or more runs/i);
    expect(chat.textContent).not.toMatch(/no longer available/i);
  });

  it("keeps long task names and run headers reachable via title on truncation", () => {
    const longTask = "repos/very-deeply-nested-module-path:some-exceedingly-long-task-name-that-must-never-widen-the-sticky-column";
    const longHeader = "benchmark-suite-with-an-extremely-descriptive-name-that-goes-on-and-on";
    state.comparisonRunIds = ["a1"];
    state.benchmarkResults = {
      benchmarks: [],
      runs: [
        {
          ...SAMPLE_RUN,
          run_id: "a1",
          benchmark_id: longHeader,
          task_runs: [
            { task_id: longTask, passed: false, failure_reason: "a very verbose failure reason that gets truncated to forty characters but stays reachable" },
          ],
        },
      ],
    };
    renderComparisonView();
    const table = chat.querySelector(".comparison-table");
    // Task name cell + header + failure-reason small all expose the full text
    // via title (the visible text is ellipsized by CSS, which happy-dom can't
    // compute — the title is the contract).
    const taskTitle = table.querySelector("td.comparison-task-col strong").getAttribute("title");
    expect(taskTitle).toContain("some-exceedingly-long-task-name");
    const headerTitle = table.querySelector("thead th[title]").getAttribute("title");
    // The header's title carries the run's whole identity — the model it
    // measured and the suite's full name (the visible text is ellipsized by
    // CSS, which happy-dom can't compute — the title is the contract).
    expect(headerTitle).toContain(longHeader);
    expect(headerTitle).toContain("gpt-4o");
    const reasonTitle = table.querySelector("tbody td small[title]").getAttribute("title");
    expect(reasonTitle).toBe("a very verbose failure reason that gets truncated to forty characters but stays reachable");
  });

  it("renders — and not rated for a run with no scored tasks, not 0/0 or 0%", () => {
    // Regression: a run with no task_runs (still running / just launched)
    // printed "0/0" in the overall summary ratio. A zero denominator now shows
    // an em dash — and no rate at all: "0%" would claim a measured failure
    // where nothing has been decided yet (the human-review honesty rule).
    state.comparisonRunIds = ["r-running"];
    state.benchmarkResults = {
      benchmarks: [],
      runs: [
        {
          ...SAMPLE_RUN,
          run_id: "r-running",
          status: "running",
          score: 0,
          passed: 0,
          failed: 0,
          task_runs: [],
        },
      ],
    };
    renderComparisonView();
    const summary = chat.querySelector(".summary-row");
    expect(summary).not.toBeNull();
    // No misleading "0/0", and no fake 0% — the cell says "not rated".
    expect(summary.textContent).not.toContain("0/0");
    expect(summary.textContent).toContain("—");
    expect(chat.textContent).toContain("not rated");
    expect(chat.textContent).not.toContain("0%");
  });

  it("flags each run column's sample count: n=1 caveat, or CI for multi-sample runs", () => {
    state.comparisonRunIds = ["a1", "a2"];
    state.benchmarkResults = {
      benchmarks: [],
      runs: [
        {
          ...SAMPLE_RUN,
          run_id: "a1",
          benchmark_id: "suite-a",
          score: 0.4,
          metadata: { samples: 1, score_ci: { low: 0.2, high: 0.8, samples: 1 } },
          task_runs: [{ task_id: "t1", passed: true }],
        },
        {
          ...SAMPLE_RUN,
          run_id: "a2",
          benchmark_id: "suite-a",
          score: 0.6,
          metadata: { samples: 3, score_ci: { low: 0.214, high: 0.714, samples: 1 } },
          task_runs: [{ task_id: "t1", passed: true }],
        },
      ],
    };
    renderComparisonView();
    const headers = chat.querySelectorAll("thead th");
    expect(headers[1].textContent).toContain("40%");
    expect(headers[1].textContent).toContain("n=1 no CI");
    expect(headers[2].textContent).toContain("60%");
    expect(headers[2].textContent).toContain("[21–71%] · n=3");
    // The multi-sample header must not carry the n=1 caveat.
    expect(headers[2].textContent).not.toContain("no CI");
  });
});

describe("renderComparisonView — column header recency", () => {
  it("shows the chat-appropriate time for a run updated today", () => {
    const today = new Date();
    today.setHours(9, 5, 0, 0);
    state.comparisonRunIds = ["a1"];
    state.benchmarkResults = {
      benchmarks: [],
      runs: [{ ...SAMPLE_RUN, run_id: "a1", updated_at: today.toISOString() }],
    };
    renderComparisonView();
    const table = chat.querySelector(".comparison-table");
    // The header small carries the recency + score: "9:05 AM · 71%".
    expect(table.textContent).toMatch(/9:05 AM|09:05/);
  });
});

describe("renderComparisonView — a column names the run it holds", () => {
  // The comparison IS the operator's "which model won?" screen: two runs of
  // ONE suite must be told apart by what they measured, not by a timestamp
  // apart. The column head and the cell's accessible name read the same
  // identity the run card does.
  const run = (id, model, extra = {}) => ({
    ...SAMPLE_RUN,
    run_id: id,
    benchmark_id: "oxmark-14",
    label: null,
    task_runs: [{ task_id: "t-one", passed: true, model }],
    ...extra,
  });

  it("names the model each run measured", () => {
    state.comparisonRunIds = ["m1", "m2"];
    state.benchmarkResults = {
      benchmarks: [],
      runs: [run("m1", "alpha-model"), run("m2", "beta-model")],
    };
    renderComparisonView();
    const headers = [...chat.querySelectorAll("thead th")].slice(1);
    expect(headers[0].textContent).toContain("alpha-model");
    expect(headers[1].textContent).toContain("beta-model");
    // The suite alone never names a column.
    expect(headers[0].textContent).not.toMatch(/oxmark-14/);
  });

  it("prefers the operator's own label and keeps the model beside it", () => {
    state.comparisonRunIds = ["l1"];
    state.benchmarkResults = {
      benchmarks: [],
      runs: [run("l1", "alpha-model", { label: "baseline arm" })],
    };
    renderComparisonView();
    const header = chat.querySelector("thead th:nth-child(2)");
    expect(header.textContent).toContain("baseline arm");
    expect(header.textContent).toContain("alpha-model");
    // The hover names the whole identity: label, model, and suite.
    expect(header.getAttribute("title")).toContain("oxmark-14");
  });

  it("a cell's accessible name names its run, not only its suite", () => {
    state.comparisonRunIds = ["m1"];
    state.benchmarkResults = { benchmarks: [], runs: [run("m1", "alpha-model")] };
    renderComparisonView();
    const cell = chat.querySelector(".comparison-cell");
    expect(cell.getAttribute("aria-label")).toContain("alpha-model");
  });
});

describe("renderComparisonView — the matrix speaks the scorecard's language", () => {
  // A failing cell states the EXPECTATION in prose (the task's own scoring
  // rules), never the backend's log line, and each column carries its run's
  // failure shape — so two runs can be compared by what went wrong and not
  // only by their scores.

  const DEFINITION = {
    benchmark_id: "oxmark-14",
    name: "OxMark 14",
    tasks: [
      { task_id: "t-text", name: "text_task", prompt: "p", scoring_rules: { expected_contains: "DIAGNOSIS: B" } },
      { task_id: "t-out", name: "out_task", prompt: "p", scoring_rules: { expected_output: "TESTS_PASSED" } },
    ],
  };

  const RUN = {
    run_id: "run-1",
    benchmark_id: "oxmark-14",
    status: "complete",
    score: 0,
    passed: 0,
    failed: 2,
    updated_at: "2026-10-19T12:00:00Z",
    task_runs: [
      { task_run_id: "tr-1", task_id: "t-text", passed: false, failure_reason: "response missing 'DIAGNOSIS: B'" },
      { task_run_id: "tr-2", task_id: "t-out", passed: false, failure_reason: "output missing 'TESTS_PASSED': /Users/d…" },
    ],
  };

  // Each test renders its own suite: the render patch skips identical markup
  // (the identical-HTML fast path), so two tests rendering the same run
  // would leave the second one looking at the PREVIOUS test's DOM. A
  // per-test benchmark_id keeps every render distinct — and the definition
  // follows it, so the cell's rules still resolve.
  function mount(runs = [RUN]) {
    const definitions = runs.map((run) => ({ ...DEFINITION, benchmark_id: run.benchmark_id }));
    state.benchmarkResults = { benchmarks: definitions, runs };
    state.comparisonRunIds = runs.map((run) => run.run_id);
    renderComparisonView();
    const table = chat.querySelector(".comparison-table");
    // The mount must be THIS run's table: the render patch skips identical
    // markup, so a stale mount would silently answer the previous test's
    // question.
    expect(table?.querySelector("thead th:nth-child(2)")?.textContent || "").toContain(runs[0].benchmark_id);
    return table;
  }

  it("states the expectation in prose instead of the backend's log line", () => {
    const details = [...mount([{ ...RUN, benchmark_id: "oxmark-prose" }]).querySelectorAll("td small")].map((el) => el.textContent);
    expect(details).toContain("the answer didn't include “DIAGNOSIS: B”");
    expect(details.some((d) => /response missing/.test(d))).toBe(false);
  });

  it("keeps the raw reason reachable in the cell's title", () => {
    const run = { ...RUN, benchmark_id: "oxmark-title" };
    const cell = [...mount([run]).querySelectorAll("td")].find((td) => td.querySelector("small"));
    expect(cell.querySelector("small").getAttribute("title")).toBe("response missing 'DIAGNOSIS: B'");
  });

  it("falls back to the raw reason when no rule explains the failure", () => {
    const run = {
      ...RUN,
      benchmark_id: "oxmark-fallback",
      // A cell whose definition task is gone (the suite was deleted): the
      // rules cannot name the expectation, so the raw reason stands.
      task_runs: [{ task_run_id: "tr-1", task_id: "t-unknown", passed: false, failure_reason: "agent crashed" }],
    };
    const cell = [...mount([run]).querySelectorAll("td")].find((td) => td.querySelector("small"));
    expect(cell.querySelector("small").textContent).toBe("agent crashed");
  });

  it("says nothing in a cell that passed", () => {
    const run = {
      ...RUN,
      benchmark_id: "oxmark-passed",
      passed: 2,
      failed: 0,
      score: 1,
      // A stale reason left on a passing cell must not print: the verdict is
      // the statement.
      task_runs: RUN.task_runs.map((cell) => ({ ...cell, passed: true })),
    };
    expect(mount([run]).querySelectorAll("td small").length).toBe(0);
  });

  it("gives each column its run's failure shape", () => {
    const summary = mount([{ ...RUN, benchmark_id: "oxmark-shape" }]).querySelector(".summary-row");
    expect(summary.innerText).toContain("0/2 · 0%");
    expect(summary.innerText).toContain("1 answer missing the expected text · 1 check that didn't print the expected output");
  });
});

describe("renderComparisonView — the cell's way onward", () => {
  // A cell in the matrix is a verdict; before this it was a verdict with no
  // door. Each cell now carries a control that opens THAT run's scorecard at
  // that task, so the operator can follow the fact into the row it came from.

  const WAY = {
    run_id: "run-way",
    benchmark_id: "oxmark-way",
    status: "complete",
    score: 0.5,
    passed: 1,
    failed: 1,
    updated_at: "2026-10-19T12:00:00Z",
    task_runs: [
      { task_run_id: "tr-way-1", task_id: "t-one", passed: true, receipt_id: "rc-1" },
      { task_run_id: "tr-way-2", task_id: "t-two", passed: false, failure_reason: "response missing 'X'" },
    ],
  };

  it("gives every cell a control naming the run and the task it opens", () => {
    state.benchmarkResults = { benchmarks: [], runs: [WAY] };
    state.comparisonRunIds = ["run-way"];
    renderComparisonView();
    const buttons = [...chat.querySelectorAll("button.comparison-cell")];
    expect(buttons.length).toBe(2);
    expect(buttons[0].dataset.action).toBe("open-run-task");
    expect(buttons[0].dataset.run).toBe("run-way");
    expect(buttons[0].dataset.task).toBe("tr-way-1");
    // The control names its way onward for a screen reader.
    expect(buttons[0].getAttribute("aria-label")).toContain("scorecard");
    expect(buttons[1].dataset.task).toBe("tr-way-2");
  });

  it("keeps the cell's own verdict and prose inside the control", () => {
    // A distinct run: the render patch skips identical markup, so a second
    // render of the same table would answer the previous test's question.
    const run = { ...WAY, benchmark_id: "oxmark-way-2" };
    state.benchmarkResults = { benchmarks: [], runs: [run] };
    state.comparisonRunIds = ["run-way"];
    renderComparisonView();
    const cell = chat.querySelector("button.comparison-cell");
    expect(cell.closest("td").getAttribute("aria-label")).toBe("passed");
  });
});

describe("comparison — differences-only + delta framing", () => {
  // Two runs of one suite usually agree on most tasks; hunting the flips by
  // eye is the compare complaint. The header carries a Differences-only
  // toggle (default off). On, the table renders exactly the tasks whose
  // verdicts differ across the selected runs — a task missing from one run
  // IS a difference — and the Overall row frames each column's delta
  // against the first run.
  beforeEach(() => {
    state.comparisonRunIds = ["d1", "d2"];
    state.comparisonDiffOnly = false;
    state.benchmarkResults = {
      benchmarks: [],
      runs: [
        {
          ...SAMPLE_RUN,
          run_id: "d1", benchmark_id: "suite-a", label: "baseline",
          passed: 2, failed: 1, score: 0.66, updated_at: "2026-06-20T11:00:00Z",
          task_runs: [
            { task_id: "t1", passed: true },
            { task_id: "t2", passed: false },
            { task_id: "t3", passed: true },
          ],
        },
        {
          ...SAMPLE_RUN,
          run_id: "d2", benchmark_id: "suite-a", label: "candidate",
          passed: 3, failed: 0, score: 1, updated_at: "2026-06-20T12:00:00Z",
          // No t3: a task missing from one selected run IS a difference.
          task_runs: [
            { task_id: "t1", passed: true },
            { task_id: "t2", passed: true },
          ],
        },
      ],
    };
    renderComparisonView();
  });

  const bodyRows = () => [...chat.querySelectorAll(".comparison-table tbody tr")]
    .filter((r) => !r.classList.contains("summary-row"));

  it("offers a Differences-only toggle, default off", () => {
    const toggle = chat.querySelector('[data-action="toggle-comparison-diff"]');
    expect(toggle).not.toBeNull();
    expect(toggle.getAttribute("aria-pressed")).toBe("false");
  });

  it("renders all task rows when the toggle is off", () => {
    expect(bodyRows()).toHaveLength(3);
  });

  it("filters to exactly the differing tasks when on — a missing cell is a difference", () => {
    state.comparisonDiffOnly = true;
    renderComparisonView();
    const rows = bodyRows();
    expect(rows).toHaveLength(2);
    expect(rows[0].textContent).toContain("t2");
    expect(rows[1].textContent).toContain("t3");
  });

  it("says when the runs agree on everything", () => {
    state.benchmarkResults.runs[1].task_runs = [
      { task_id: "t1", passed: true },
      { task_id: "t2", passed: false },
      { task_id: "t3", passed: true },
    ];
    state.comparisonDiffOnly = true;
    renderComparisonView();
    expect(bodyRows()).toHaveLength(0);
    expect(chat.textContent).toContain("agree");
  });

  it("frames each column's delta against the first run", () => {
    const cells = [...chat.querySelectorAll(".comparison-table .summary-row td")];
    expect(cells[1].textContent).toContain("baseline");
    expect(cells[2].textContent).toContain("Δ");
    expect(cells[2].textContent).toContain("+1");
  });

  it("clicking the toggle flips the filter and repaints", () => {
    chat.querySelector('[data-action="toggle-comparison-diff"]').click();
    expect(state.comparisonDiffOnly).toBe(true);
    expect(bodyRows()).toHaveLength(2);
    expect(chat.querySelector('[data-action="toggle-comparison-diff"]').getAttribute("aria-pressed")).toBe("true");
  });
});

describe("sticky header contract", () => {
  // The run headers scrolled away vertically on long tables — the
  // 14-row table was exactly the case — because .comparison-scroll is a
  // scroll container in BOTH axes (overflow-x: auto forces overflow-y to
  // auto), so vertical sticky must engage INSIDE it. The contract: the
  // wrapper bounds its height so tall tables scroll within it, the thead's
  // cells stick to its top with an opaque background, and the corner cell
  // (the task column's own header) keeps winning the stacking order while
  // sticking on BOTH axes. Read at the source level, the theme.test.js way:
  // happy-dom computes no layout, and the mid-scroll capture is the ground
  // truth.
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");
  const css = readFileSync(join(__dirname, "..", "..", "styles.css"), "utf8");

  it("bounds the comparison wrapper so the table scrolls within it", () => {
    const rule = css.match(/\.comparison-scroll \{([^}]*)\}/);
    expect(rule).not.toBeNull();
    expect(rule[1]).toMatch(/max-height:\s*calc\(/);
  });

  it("sticks the header row to the wrapper's top, opaquely", () => {
    const rule = css.match(/\.comparison-table thead th \{([^}]*)\}/);
    expect(rule).not.toBeNull();
    expect(rule[1]).toMatch(/position:\s*sticky/);
    expect(rule[1]).toMatch(/top:\s*0/);
    expect(rule[1]).toMatch(/background:\s*var\(--bg\)/);
  });

  it("the corner header wins the stacking order on both axes", () => {
    const rule = css.match(/\.comparison-table thead \.comparison-task-col \{([^}]*)\}/);
    expect(rule).not.toBeNull();
    expect(rule[1]).toMatch(/z-index:\s*3/);
  });
});
