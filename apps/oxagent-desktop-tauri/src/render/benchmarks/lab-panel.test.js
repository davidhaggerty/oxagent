// Benchmark-panel rendering tests: the run-card kebab, the panel's recent-run
// grouping + queue layout, and the scroll-preservation regression. These assert
// on pure render output (runCardActions / benchmarkPanel) and on renderChat's
// scroll-restoration contract.

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat, parse, SAMPLE_RUN } from "../../test/_harness.js";
import { runCardActions, benchmarkPanel, renderChat } from "../../render.js";
// The jump-chip describe dispatches real clicks, which the document-level
// listener in actions.js handles — importing it here wires that listener for
// this file (the definition.test.js pattern).
import "../../actions.js";

describe("runCardActions — primary + kebab declutter", () => {
  beforeEach(() => {
    state.comparisonRunIds = [];
    state.cardMenu = null;
  });

  it("renders exactly one primary action (View Scorecard) and a kebab trigger", () => {
    const node = parse(runCardActions(SAMPLE_RUN));
    expect(node.querySelectorAll("button.primary")).toHaveLength(1);
    expect(node.querySelector('button.primary[data-action="scorecard"][data-run="run-123"]')).not.toBeNull();
    // The kebab trigger is the only other top-level button when the menu is closed.
    expect(node.querySelector('button[data-action="toggle-card-menu"][data-card="run:run-123"]')).not.toBeNull();
    // No inline secondary actions bleed out of the menu when it's closed.
    expect(node.querySelector('[data-action="rerun-benchmark"]')).toBeNull();
    expect(node.querySelector('[data-action="delete-benchmark-run"]')).toBeNull();
    expect(node.querySelector('[data-action="add-to-comparison"]')).toBeNull();
  });

  it("reveals Rename / Re-run / Compare / Delete only when the kebab is open", () => {
    state.cardMenu = "run:run-123";
    const node = parse(runCardActions(SAMPLE_RUN));
    const menu = node.querySelector(".overflow-menu[data-menu]");
    expect(menu).not.toBeNull();
    expect(menu.querySelector('button[data-action="rename-benchmark-run"][data-run="run-123"]')).not.toBeNull();
    expect(menu.querySelector('button[data-action="rerun-benchmark"][data-run="run-123"]')).not.toBeNull();
    expect(menu.querySelector('button[data-action="add-to-comparison"][data-run="run-123"]')).not.toBeNull();
    const del = menu.querySelector('button.danger[data-action="delete-benchmark-run"][data-run="run-123"]');
    expect(del).not.toBeNull();
  });

  it("offers Remove (not Compare) when the run is already in the comparison set", () => {
    state.cardMenu = "run:run-123";
    state.comparisonRunIds = ["run-123"];
    const node = parse(runCardActions(SAMPLE_RUN));
    const menu = node.querySelector(".overflow-menu[data-menu]");
    expect(menu.querySelector('[data-action="remove-from-comparison"]')).not.toBeNull();
    expect(menu.querySelector('[data-action="add-to-comparison"]')).toBeNull();
  });

  it("keys the open state on the run id, so two cards never share a menu", () => {
    state.cardMenu = "run:other";
    const node = parse(runCardActions(SAMPLE_RUN));
    // A different card's key means this card's dropdown stays closed.
    expect(node.querySelector(".overflow-menu[data-menu]")).toBeNull();
  });
});

describe("the comparison bar names the runs it holds", () => {
  // The bar said HOW MANY runs are selected. The run cards carry no
  // "selected" mark of their own, so a bar that only counts left the
  // operator unable to see what they picked — the comparison's columns name
  // the runs, but the bar (the thing that holds the picks) did not.
  beforeEach(() => {
    state.loading = false;
    state.benchmarkResults = {
      benchmarks: [],
      runs: [
        { ...SAMPLE_RUN, run_id: "run-a", label: "baseline", updated_at: "2026-06-20T11:00:00Z" },
        { ...SAMPLE_RUN, run_id: "run-b", label: "after-fix", updated_at: "2026-06-20T11:00:00Z" },
      ],
    };
    state.hiddenBenchmarkRunIds = new Set();
    state.showHiddenBenchmarkRuns = false;
    state.showOlderBenchmarkRuns = false;
    state.comparisonRunIds = [];
  });

  it("names the selected runs", () => {
    state.comparisonRunIds = ["run-a", "run-b"];
    const bar = parse(benchmarkPanel()).querySelector(".comparison-bar");
    expect(bar).not.toBeNull();
    // The operator's own words for the two runs.
    expect(bar.textContent).toContain("baseline");
    expect(bar.textContent).toContain("after-fix");
    // The count still says how many.
    expect(bar.textContent).toContain("2 runs selected for comparison");
  });

  it("names an unlabelled run by the model it measured", () => {
    state.benchmarkResults = {
      benchmarks: [],
      runs: [
        {
          ...SAMPLE_RUN,
          run_id: "run-a",
          label: undefined,
          updated_at: "2026-06-20T11:00:00Z",
          task_runs: [{ task_id: "t1", model: "probe-model", passed: true }],
        },
      ],
    };
    state.comparisonRunIds = ["run-a"];
    const bar = parse(benchmarkPanel()).querySelector(".comparison-bar");
    expect(bar).not.toBeNull();
    expect(bar.textContent).toContain("probe-model");
  });
});

describe("benchmarkPanel — recent run declutter", () => {
  beforeEach(() => {
    state.loading = false;
    state.benchmarkResults = {
      benchmarks: [],
      runs: [
        { ...SAMPLE_RUN, run_id: "recent", updated_at: "2026-06-20T11:00:00Z" },
        { ...SAMPLE_RUN, run_id: "boundary", updated_at: "2026-06-19T12:00:00Z" },
        { ...SAMPLE_RUN, run_id: "older", updated_at: "2026-06-19T11:59:59Z" },
      ],
    };
    state.hiddenBenchmarkRunIds = new Set();
    state.showHiddenBenchmarkRuns = false;
    state.showOlderBenchmarkRuns = false;
    state.comparisonRunIds = [];
  });

  it("shows runs from the last 24 hours and collapses older runs by default", () => {
    const now = Date.now;
    Date.now = () => Date.parse("2026-06-20T12:00:00Z");
    let node;
    try {
      node = parse(benchmarkPanel());
    } finally {
      Date.now = now;
    }

    const disclosure = node.querySelector("details.older-runs");
    expect(disclosure).not.toBeNull();
    expect(disclosure.open).toBe(false);
    expect(disclosure.querySelector("summary").textContent).toContain("1 run older than 24 hours");
    expect(disclosure.querySelector('[data-run="older"]')).not.toBeNull();
    expect(disclosure.querySelector('[data-run="boundary"]')).toBeNull();
    expect(node.querySelector('[data-run="recent"]')).not.toBeNull();
    expect(node.querySelector('[data-run="boundary"]')).not.toBeNull();
  });

  it("preserves the expanded older-run list across renders", () => {
    state.showOlderBenchmarkRuns = true;
    const now = Date.now;
    Date.now = () => Date.parse("2026-06-20T12:00:00Z");
    let disclosure;
    try {
      disclosure = parse(benchmarkPanel()).querySelector("details.older-runs");
    } finally {
      Date.now = now;
    }
    expect(disclosure.open).toBe(true);
    expect(disclosure.querySelector("summary").getAttribute("aria-expanded")).toBe("true");
  });

  it("the score orb names its denominator for screen readers, not just hover", () => {
    // The #498 denominator disclosure was mouse-hover-only (a title on a plain
    // div). role="img" + aria-label carry the same fact to AT + keyboard users.
    const now = Date.now;
    Date.now = () => Date.parse("2026-06-20T12:00:00Z");
    let node;
    try {
      node = parse(benchmarkPanel());
    } finally {
      Date.now = now;
    }
    const orb = node.querySelector('[data-run="recent"] .score-orb');
    expect(orb).not.toBeNull();
    expect(orb.getAttribute("role")).toBe("img");
    expect(orb.getAttribute("aria-label")).toBe("71% — 14 scored tasks");
  });

  it("an all-pending human-review run reads not-rated — never a 0% orb", () => {
    // A finished human-review run has no verdicts yet: 0% would claim a
    // failure nobody recorded, so the orb reads "—" and the card wears the
    // review band until verdicts land.
    const now = Date.now;
    Date.now = () => Date.parse("2026-06-20T12:00:00Z");
    let node;
    try {
      state.benchmarkResults = {
        benchmarks: [],
        runs: [
          { ...SAMPLE_RUN, run_id: "review-me", status: "complete", score: 0, passed: 0, failed: 0,
            updated_at: "2026-06-20T11:00:00Z",
            task_runs: [
              { task_run_id: "c1", task_id: "pagoda", passed: false, review_state: "pending" },
              { task_run_id: "c2", task_id: "pagoda", passed: false, review_state: "pending" },
            ] },
        ],
      };
      node = parse(benchmarkPanel());
    } finally {
      Date.now = now;
    }
    const card = node.querySelector('[data-run="review-me"]');
    expect(card).not.toBeNull();
    expect(card.className).toContain("review");
    const orb = card.querySelector(".score-orb");
    expect(orb.textContent).toContain("—");
    expect(orb.getAttribute("aria-label")).toBe("Not rated — 2 awaiting your review");
    expect(card.querySelector(".pill.review")?.textContent).toBe("ready for review");
    expect(card.querySelector("small").textContent).toContain("2 awaiting review");
  });

  it("a mixed run keeps its scored orb and names the awaiting count", () => {
    const now = Date.now;
    Date.now = () => Date.parse("2026-06-20T12:00:00Z");
    let node;
    try {
      state.benchmarkResults = {
        benchmarks: [],
        runs: [
          { ...SAMPLE_RUN, run_id: "mixed", status: "complete", score: 0.5, passed: 1, failed: 0,
            updated_at: "2026-06-20T11:00:00Z",
            task_runs: [
              { task_run_id: "c1", task_id: "t", passed: true },
              { task_run_id: "c2", task_id: "t", passed: false, review_state: "pending" },
            ] },
        ],
      };
      node = parse(benchmarkPanel());
    } finally {
      Date.now = now;
    }
    const card = node.querySelector('[data-run="mixed"]');
    const orb = card.querySelector(".score-orb");
    expect(orb.textContent).toContain("50%");
    expect(orb.getAttribute("aria-label")).toBe("50% — 1 scored task · 1 awaiting review");
    expect(card.querySelector(".pill.review")).not.toBeNull();
    expect(card.querySelector("small").textContent).toContain("1 awaiting review");
  });

  it("renders an active run only in the Queue — never as a recent-group card", () => {
    // Regression: active runs were included in recentRuns/olderRuns, so a
    // running run rendered BOTH in the Queue and as a completed-style card with
    // a 0% score orb + a full kebab (which allowed Hide/Delete mid-run).
    const now = Date.now;
    Date.now = () => Date.parse("2026-06-20T12:00:00Z");
    state.hiddenBenchmarkRunIds = new Set();
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "oxmark-14", name: "Suite", tasks: [] }],
      runs: [
        { ...SAMPLE_RUN, run_id: "active", status: "running", updated_at: "2026-06-20T11:00:00Z" },
        { ...SAMPLE_RUN, run_id: "done", status: "complete", updated_at: "2026-06-20T10:00:00Z" },
      ],
    };
    let node;
    try {
      node = parse(benchmarkPanel());
    } finally {
      Date.now = now;
    }
    // The active run's card lives in the Queue.
    expect(node.querySelector('.queue-card [data-run="active"]')).not.toBeNull();
    // It must NOT also appear as a group run card (in a benchmark-group list).
    expect(node.querySelector('.benchmark-group .benchmark-run-card[data-run="active"]')).toBeNull();
    // The terminal run renders in the recent group.
    expect(node.querySelector('.benchmark-group .benchmark-run-card[data-run="done"]')).not.toBeNull();
  });

  it("groups recent runs by benchmark definition", () => {
    state.benchmarkResults = {
      benchmarks: [
        { benchmark_id: "suite-a", name: "Suite A", tasks: [] },
        { benchmark_id: "suite-b", name: "Suite B", tasks: [] },
      ],
      runs: [
        { ...SAMPLE_RUN, run_id: "a1", benchmark_id: "suite-a", updated_at: "2026-06-20T11:00:00Z" },
        { ...SAMPLE_RUN, run_id: "a2", benchmark_id: "suite-a", updated_at: "2026-06-20T10:00:00Z" },
        { ...SAMPLE_RUN, run_id: "b1", benchmark_id: "suite-b", updated_at: "2026-06-20T09:00:00Z" },
      ],
    };
    const now = Date.now;
    Date.now = () => Date.parse("2026-06-20T12:00:00Z");
    let node;
    try {
      node = parse(benchmarkPanel());
    } finally {
      Date.now = now;
    }
    const groups = node.querySelectorAll(".benchmark-group");
    expect(groups).toHaveLength(2);
    expect(groups[0].querySelector(".benchmark-group-title strong").textContent).toBe("Suite A");
    expect(groups[0].querySelectorAll('[data-action="scorecard"]').length).toBe(2);
    expect(groups[1].querySelector(".benchmark-group-title strong").textContent).toBe("Suite B");
  });

  it("marks the definitions grid and run groups with list/listitem semantics", () => {
    // A11y: the definitions and runs are flat div/article soup; SR users get
    // no "list" announcement or navigation. Containers carry role=list and
    // each card role=listitem.
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "suite-a", name: "Suite A", tasks: [] }],
      runs: [{ ...SAMPLE_RUN, run_id: "a1", benchmark_id: "suite-a", updated_at: "2026-06-20T11:00:00Z" }],
    };
    const now = Date.now;
    Date.now = () => Date.parse("2026-06-20T12:00:00Z");
    let node;
    try {
      node = parse(benchmarkPanel());
    } finally {
      Date.now = now;
    }
    const defGrid = node.querySelector(".definition-grid");
    expect(defGrid.getAttribute("role")).toBe("list");
    // A div, not an article: inside role=list the card's announced role IS
    // listitem, and axe forbids role="listitem" on <article> (aria-allowed-role).
    const defCard = defGrid.querySelector(".benchmark-definition");
    expect(defCard.getAttribute("role")).toBe("listitem");
    expect(defCard.tagName).toBe("DIV");
    const runList = node.querySelector(".benchmark-group-runs");
    expect(runList.getAttribute("role")).toBe("list");
    // A div, not an article (aria-allowed-role — see the definition card).
    const runCard = runList.querySelector(".benchmark-run-card");
    expect(runCard.getAttribute("role")).toBe("listitem");
    expect(runCard.tagName).toBe("DIV");
  });

  it("consolidates the empty state into one onboarding surface", () => {
    state.benchmarkResults = { benchmarks: [], runs: [] };
    state.loading = false;
    const node = parse(benchmarkPanel());
    expect(node.querySelector(".benchmark-welcome")).not.toBeNull();
    expect(node.querySelector(".benchmark-queue-section")).toBeNull();
    expect(node.querySelectorAll('[data-action="new-benchmark"]')).toHaveLength(1);
    expect(node.textContent).not.toContain("0 reusable suites");
  });

  it("shows a live run's execution count and start time", () => {
    state.benchmarkResults = {
      benchmarks: [],
      runs: [{
        ...SAMPLE_RUN,
        status: "running",
        started_at: "2026-06-20T01:00:00Z",
        metadata: { task_count: 14, samples: 5, current_task_index: 4, current_task_name: "protocol" },
        task_runs: [{ passed: true, task_id: "t1" }],
      }],
    };
    const queue = parse(benchmarkPanel()).querySelector(".queue-card");
    expect(queue.textContent).toContain("5 executions per task");
    expect(queue.textContent).toContain("started");
  });

  it("does not render a literal '?' denominator when the task count is unknown", () => {
    // Regression: when the definition isn't loaded, totalTasks is 0 (no
    // metadata.task_count and no task_runs yet to fall back on) and the card
    // printed "0/? (0%)" + aria-label "0 of ? tasks". Both now fall back to a
    // neutral phrasing until the real count lands.
    state.benchmarkResults = {
      benchmarks: [],
      runs: [{
        ...SAMPLE_RUN,
        status: "running",
        started_at: "2026-06-20T01:00:00Z",
        // No metadata.task_count, no task_runs → totalTasks is 0 (unknown).
        task_runs: [],
      }],
    };
    const queue = parse(benchmarkPanel()).querySelector(".queue-card");
    // No literal '?' in the visible progress text or the progressbar label.
    expect(queue.textContent).not.toContain("/?");
    expect(queue.textContent).not.toMatch(/of \? tasks/i);
    const bar = queue.querySelector(".progress-bar");
    expect(bar.getAttribute("aria-label")).not.toContain("?");
  });

  it("renders the meter indeterminate when the total is unknown — never a false 0% ", () => {
    // The bar claims a fraction only when the denominator is known: with no
    // task_count AND no task_runs (a legacy running run), an empty bar +
    // aria-valuenow="0" would claim "0%" while the total is actually pending
    // — and read the same to screen readers.
    state.benchmarkResults = {
      benchmarks: [],
      runs: [{
        ...SAMPLE_RUN,
        status: "running",
        started_at: "2026-06-20T01:00:00Z",
        // No metadata.task_count, no task_runs → totalTasks is 0 (unknown).
        task_runs: [],
      }],
    };
    const queue = parse(benchmarkPanel()).querySelector(".queue-card");
    const bar = queue.querySelector(".progress-bar");
    expect(bar.classList.contains("progress-bar--unknown")).toBe(true);
    // No numeric value claim: valuenow omitted, valuetext states what is known.
    // The denominator counts CELLS (tasks × models), which is why the readout
    // says "cells" and the definition card says "tasks".
    expect(bar.hasAttribute("aria-valuenow")).toBe(false);
    expect(bar.getAttribute("aria-valuetext")).toBe("0 cells scored — total pending");
    // No inline fill percentage either — the CSS renders the shimmer sweep.
    expect(bar.getAttribute("style")).toBeNull();
  });

  it("keeps the numeric meter when the task total is known", () => {
    state.benchmarkResults = {
      benchmarks: [],
      runs: [{
        ...SAMPLE_RUN,
        status: "running",
        started_at: "2026-06-20T01:00:00Z",
        metadata: { task_count: 4, samples: 1 },
        task_runs: [{ passed: true, task_id: "t1" }],
      }],
    };
    const queue = parse(benchmarkPanel()).querySelector(".queue-card");
    const bar = queue.querySelector(".progress-bar");
    expect(bar.classList.contains("progress-bar--unknown")).toBe(false);
    expect(bar.getAttribute("aria-valuenow")).toBe("25");
    expect(bar.getAttribute("aria-valuetext")).toBeNull();
    expect(bar.getAttribute("style")).toContain("--progress:25%");
  });

  it("disables the Compare button below two selected runs", () => {
    // The comparison contract is "two or more"; a single picked run produced a
    // trivial one-column table. The button is now disabled (and notes "select
    // one more") until a second run is added.
    state.comparisonRunIds = ["recent"];
    const node = parse(benchmarkPanel());
    const bar = node.querySelector(".comparison-bar");
    expect(bar).not.toBeNull();
    expect(bar.querySelector('[data-action="compare-runs"]').disabled).toBe(true);
    expect(bar.textContent).toContain("select one more");
  });
});

describe("benchmarks tab — panel scrolls so recent runs stay reachable", () => {
  // Regression: the benchmarks tab has only one element after the tabs (no
  // header/composer like chat), so its transcript auto-placed into the
  // workspace's `auto` grid row and lost its height cap — overflow:auto never
  // engaged, the panel got clipped, and there was no scrollbar to reach the
  // recent-runs section. The transcript now carries .transcript-benchmarks,
  // which the CSS spans into the flexible grid row.
  beforeEach(() => {
    state.sessions = [];
    state.selectedSessionId = null;
    state.centerTab = "benchmarks";
    state.viewMode = "chat";
    state.error = null;
    state.info = { model: "gpt-4o" };
    state.fleet = { agents: [] };
    state.providerConfig = { providers: [] };
    state.menuOpen = false;
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "oxmark-14", name: "OxMark 14", tasks: [] }],
      runs: [],
    };
    state.hiddenBenchmarkRunIds = new Set();
    state.showHiddenBenchmarkRuns = false;
    state.showOlderBenchmarkRuns = false;
    state.comparisonRunIds = [];
  });

  it("renders the panel inside a transcript that spans the flexible grid row", () => {
    renderChat();
    const transcript = chat.querySelector("#transcript");
    expect(transcript).not.toBeNull();
    expect(transcript.classList.contains("transcript-benchmarks")).toBe(true);
    // The panel and populated Definitions section must be in the rendered DOM.
    // With definitions present, the Recent runs section renders its empty
    // State + Run CTA instead of being omitted.
    expect(transcript.querySelector(".benchmark-panel")).not.toBeNull();
    expect(transcript.textContent).toContain("Definitions");
    expect(transcript.textContent).toContain("Recent runs");
    expect(transcript.querySelector(".empty-run-cta")).not.toBeNull();
  });
});

describe("scroll preservation across renderChat rebuilds", () => {
  // Regression: toggling a benchmark run card's kebab called renderChat(),
  // which rebuilds chat.innerHTML and reset #transcript.scrollTop to 0 — the
  // panel snapped to the top instead of staying where the user clicked.
  beforeEach(() => {
    state.loading = false;
    state.error = null;
    state.centerTab = "benchmarks";
    state.viewMode = "chat";
    state.cardMenu = null;
    state.comparisonRunIds = [];
    state.benchmarkResults = {
      benchmarks: [],
      runs: [{ ...SAMPLE_RUN, run_id: "run-a" }, { ...SAMPLE_RUN, run_id: "run-b" }],
    };
  });

  it("restores #transcript scrollTop after a re-render", () => {
    renderChat();
    const transcript = document.querySelector("#transcript");
    expect(transcript).not.toBeNull();
    transcript.scrollTop = 400;
    // A no-op re-render (same state) must not reset the scroll position.
    renderChat();
    expect(document.querySelector("#transcript").scrollTop).toBe(400);
  });
});

describe("benchmarkRunCard — uncertainty on completed runs", () => {
  beforeEach(() => {
    state.loading = false;
    state.error = null;
    state.centerTab = "benchmarks";
    state.viewMode = "chat";
    state.cardMenu = null;
    state.comparisonRunIds = [];
    state.benchmarkResults = { benchmarks: [], runs: [] };
  });

  it("flags a single-execution run with the n=1 no-CI caveat", () => {
    state.benchmarkResults = {
      benchmarks: [],
      runs: [{
        ...SAMPLE_RUN,
        status: "complete",
        metadata: { samples: 1, score_ci: { low: 0.2, high: 0.8, samples: 14 } },
      }],
    };
    const node = parse(benchmarkPanel());
    const card = node.querySelector(".benchmark-run-card:not(.queue-card)");
    expect(card.textContent).toContain("single execution/task");
    expect(card.textContent).toContain("n=1 no CI");
  });

  it("shows the CI on a multi-sample run instead of the caveat", () => {
    state.benchmarkResults = {
      benchmarks: [],
      runs: [{
        ...SAMPLE_RUN,
        status: "complete",
        metadata: { samples: 3, score_ci: { low: 0.214, high: 0.714, samples: 14 } },
      }],
    };
    const node = parse(benchmarkPanel());
    const card = node.querySelector(".benchmark-run-card:not(.queue-card)");
    expect(card.textContent).toContain("3 executions/task");
    expect(card.textContent).toContain("CI [21–71%]");
    expect(card.textContent).not.toContain("no CI");
  });
});

describe("benchmarkPanel — empty-runs CTA", () => {
  it("the empty runs state carries a Run button targeting the first definition", () => {
    state.loading = false;
    state.hiddenBenchmarkRunIds = new Set();
    state.showHiddenBenchmarkRuns = false;
    state.showOlderBenchmarkRuns = false;
    state.comparisonRunIds = [];
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "b1", name: "General", tasks: [] }],
      runs: [],
    };
    const node = parse(benchmarkPanel());
    const cta = node.querySelector(".empty-run-cta");
    expect(cta).not.toBeNull();
    expect(cta.dataset.benchmark).toBe("b1");
    expect(cta.textContent).toContain("Run General");
    expect(cta.dataset.action).toBe("run-benchmark");
  });

  it("no definitions means no CTA (the welcome surface owns onboarding)", () => {
    state.loading = false;
    state.hiddenBenchmarkRunIds = new Set();
    state.showHiddenBenchmarkRuns = false;
    state.showOlderBenchmarkRuns = false;
    state.comparisonRunIds = [];
    state.benchmarkResults = { benchmarks: [], runs: [] };
    const node = parse(benchmarkPanel());
    expect(node.querySelector(".empty-run-cta")).toBeNull();
  });
});

describe("benchmarkQueueCard — queued small line", () => {
  it("a queued run does not claim '0 passed · 0 failed · — elapsed'", () => {
    state.hiddenBenchmarkRunIds = new Set();
    state.showHiddenBenchmarkRuns = false;
    state.comparisonRunIds = [];
    state.benchmarkResults = {
      benchmarks: [],
      runs: [{ ...SAMPLE_RUN, run_id: "q1", status: "queued", started_at: null, passed: 0, failed: 0 }],
    };
    const node = parse(benchmarkPanel());
    const card = node.querySelector(".queue-card");
    // The queued card's counters line names the state instead of zeroes.
    expect(card.querySelector(".bm-run-counters").textContent).toContain("Nothing has run yet");
    expect(card.textContent).not.toContain("passed");
    expect(card.textContent).not.toContain("elapsed");
  });

  it("a queued run says 'queued at', never 'started' ", () => {
    // SAMPLE_RUN carries created_at; a queued run with no started_at must not
    // Claim it started.
    state.hiddenBenchmarkRunIds = new Set();
    state.showHiddenBenchmarkRuns = false;
    state.comparisonRunIds = [];
    state.benchmarkResults = {
      benchmarks: [],
      runs: [{ ...SAMPLE_RUN, run_id: "q2", status: "queued", started_at: null }],
    };
    const node = parse(benchmarkPanel());
    const meta = node.querySelector(".queue-card .bm-run-meta").textContent;
    expect(meta).toContain("queued at");
    expect(meta).not.toContain("started");
  });

  it("a running card keeps the full metrics line", () => {
    state.hiddenBenchmarkRunIds = new Set();
    state.showHiddenBenchmarkRuns = false;
    state.comparisonRunIds = [];
    state.benchmarkResults = {
      benchmarks: [],
      runs: [{ ...SAMPLE_RUN, run_id: "r2", status: "running", started_at: "2026-06-20T10:00:00Z", passed: 2, failed: 1 }],
    };
    const node = parse(benchmarkPanel());
    const card = node.querySelector(".queue-card");
    const small = card.querySelector("small").textContent;
    expect(small).toContain("passed");
    expect(small).toContain("elapsed");
  });
});

describe("truncated card titles carry a full-name tooltip", () => {
  it("the run card title exposes the full label on hover", () => {
    state.hiddenBenchmarkRunIds = new Set();
    state.showHiddenBenchmarkRuns = false;
    state.comparisonRunIds = [];
    state.benchmarkResults = {
      benchmarks: [],
      runs: [{ ...SAMPLE_RUN, run_id: "r1", status: "complete", label: "A very long benchmark label that truncates" }],
    };
    const node = parse(benchmarkPanel());
    const strong = node.querySelector(".run-title strong");
    expect(strong.getAttribute("title")).toBe("A very long benchmark label that truncates");
  });
});

describe("benchmark-group avg score", () => {
  function groupHtml(runs) {
    state.hiddenBenchmarkRunIds = new Set();
    state.showHiddenBenchmarkRuns = false;
    state.comparisonRunIds = [];
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "b1", name: "Suite", tasks: [] }],
      runs,
    };
    const node = parse(benchmarkPanel());
    return node.querySelector(".benchmark-group .benchmark-group-stats").textContent;
  }

  it("averages only scored runs and notes the partial count", () => {
    const stats = groupHtml([
      { ...SAMPLE_RUN, run_id: "a", status: "complete", score: 0.8 },
      { ...SAMPLE_RUN, run_id: "b", status: "complete", score: undefined }, // unscored
    ]);
    expect(stats).toContain("Avg score 80%");
    expect(stats).toContain("1 of 2 scored");
  });

  it("says 'No scores yet' when nothing scored", () => {
    const stats = groupHtml([{ ...SAMPLE_RUN, run_id: "c", status: "complete", score: undefined }]);
    expect(stats).toContain("No scores yet");
    expect(stats).not.toContain("0%");
  });
});

describe("queue-card cell matrix (tasks × models)", () => {
  function mountRun(overrides) {
    state.hiddenBenchmarkRunIds = new Set();
    state.showHiddenBenchmarkRuns = false;
    state.comparisonRunIds = [];
    state.benchmarkResults = {
      benchmarks: [],
      runs: [{ ...SAMPLE_RUN, run_id: "q", status: "running", ...overrides }],
    };
    return parse(benchmarkPanel()).querySelector(".queue-card");
  }

  it("draws one lane per model and one slice per task", () => {
    const card = mountRun({
      target_agents: ["target_a", "target_b"],
      metadata: { task_count: 4 },
      task_runs: [
        { task_id: "t1", target_agent: "target_a", passed: true },
        { task_id: "t1", target_agent: "target_b", passed: false },
        { task_id: "t2", target_agent: "target_a", passed: true },
      ],
    });
    const lanes = card.querySelectorAll(".bm-lane");
    expect(lanes).toHaveLength(2);
    expect(lanes[0].querySelectorAll(".bm-slice")).toHaveLength(2);
    expect(lanes[0].querySelectorAll(".bm-slice.is-passed")).toHaveLength(2);
    expect(lanes[1].querySelectorAll(".bm-slice.is-failed")).toHaveLength(1);
    // The shape line is what makes "3 of 4 cells" legible beside a 2-task suite.
    expect(card.textContent).toContain("2 tasks × 2 models");
  });

  it("marks a cell in flight as running, never as a verdict", () => {
    const card = mountRun({
      metadata: {
        task_count: 2,
        current_cells: [{ ordinal: 2, task_id: "t2", task_name: "Garden", target: "gpt-4o" }],
      },
      task_runs: [{ task_id: "t1", target_agent: "gpt-4o", passed: true }],
    });
    expect(card.querySelectorAll(".bm-slice")).toHaveLength(2);
    expect(card.querySelectorAll(".bm-slice.is-running")).toHaveLength(1);
    expect(card.querySelector(".bm-lane-live")).not.toBeNull();
  });

  it("folds a long suite's tail into one slice that names the rest", () => {
    const task_runs = Array.from({ length: 50 }, (_, i) => ({
      task_id: `t${i}`,
      target_agent: "gpt-4o",
      passed: true,
    }));
    const card = mountRun({ metadata: { task_count: 50 }, task_runs, passed: 50, failed: 0 });
    const lane = card.querySelector(".bm-lane");
    expect(lane.querySelectorAll(".bm-slice")).toHaveLength(40);
    const tail = lane.querySelector(".bm-slice:last-child");
    expect(tail.getAttribute("title")).toContain("11 more tasks");
  });
});

describe("run-card description line", () => {
  it("omits the description paragraph when there is nothing to say", () => {
    state.hiddenBenchmarkRunIds = new Set();
    state.showHiddenBenchmarkRuns = false;
    state.comparisonRunIds = [];
    state.benchmarkResults = {
      benchmarks: [],
      runs: [{ ...SAMPLE_RUN, run_id: "d1", status: "complete", task_runs: [], target_agents: [], started_at: null, created_at: null, finished_at: null, updated_at: null }],
    };
    const node = parse(benchmarkPanel());
    const card = node.querySelector('[data-run="d1"]');
    expect(card.querySelector("p")).toBeNull();
  });

  it("keeps the description when model or started time exists", () => {
    state.hiddenBenchmarkRunIds = new Set();
    state.showHiddenBenchmarkRuns = false;
    state.comparisonRunIds = [];
    state.benchmarkResults = {
      benchmarks: [],
      runs: [{ ...SAMPLE_RUN, run_id: "d2", status: "complete", task_runs: [{ task_id: "t", passed: true, model: "gpt-4o" }] }],
    };
    const node = parse(benchmarkPanel());
    const card = node.querySelector('[data-run="d2"]');
    expect(card.querySelector("p")).not.toBeNull();
  });

  it("never claims 'Auto' as a model name in the description", () => {
    state.hiddenBenchmarkRunIds = new Set();
    state.showHiddenBenchmarkRuns = false;
    state.comparisonRunIds = [];
    state.benchmarkResults = {
      benchmarks: [],
      runs: [{ ...SAMPLE_RUN, run_id: "d3", status: "complete", task_runs: [], target_agents: [] }],
    };
    const node = parse(benchmarkPanel());
    const card = node.querySelector('[data-run="d3"]');
    const desc = card.querySelector("p");
    expect(desc).not.toBeNull(); // started-time segment still shows
    expect(desc.textContent).not.toContain("Auto");
  });
});

describe("benchmarkPanel — lab name filter", () => {
  beforeEach(() => {
    state.loading = false;
    state.labSearch = "";
    state.hiddenBenchmarkRunIds = new Set();
    state.showHiddenBenchmarkRuns = false;
    state.showOlderBenchmarkRuns = false;
    state.comparisonRunIds = [];
    state.benchmarkResults = {
      benchmarks: [
        { benchmark_id: "oxmark-14", name: "OxMark 14", description: "structured reasoning", tasks: [] },
        { benchmark_id: "py-lint", name: "Python lint", description: "lint tasks", tasks: [] },
      ],
      runs: [
        { ...SAMPLE_RUN, run_id: "r1", label: "OxAgent run", benchmark_id: "oxmark-14" },
        { ...SAMPLE_RUN, run_id: "r2", label: "Lint sweep", benchmark_id: "py-lint" },
      ],
    };
  });

  it("renders the filter input whenever there is anything to filter", () => {
    const node = parse(benchmarkPanel());
    const input = node.querySelector('[data-input="lab-search"]');
    expect(input).not.toBeNull();
    expect(input.getAttribute("aria-label")).toBe("Filter benchmarks");
  });

  it("filters definitions and runs by name, case-insensitively", () => {
    state.labSearch = "python";
    const node = parse(benchmarkPanel());
    expect(node.querySelector('[data-action="view-benchmark-definition"][data-benchmark="py-lint"]')).not.toBeNull();
    expect(node.querySelector('[data-action="view-benchmark-definition"][data-benchmark="oxmark-14"]')).toBeNull();
    expect(node.querySelector('[data-run="r2"]')).not.toBeNull();
    expect(node.querySelector('[data-run="r1"]')).toBeNull();
    // Section counts reflect the filtered lists.
    const defHead = [...node.querySelectorAll(".section-heading")]
      .find((h) => h.querySelector("span")?.textContent === "Definitions");
    expect(defHead.querySelector("small").textContent).toBe("1 reusable suite");
  });

  it("shows a no-match message instead of the fresh-account welcome", () => {
    state.labSearch = "zzz";
    const node = parse(benchmarkPanel());
    expect(node.textContent).toContain("No benchmarks match");
    expect(node.textContent).not.toContain("Create your first benchmark");
    // The sections don't render over the no-match state.
    expect(node.querySelector('[data-input="lab-search"]')).not.toBeNull();
    expect(node.querySelector('[data-run="r1"]')).toBeNull();
  });

  it("keeps the welcome panel when there is nothing at all and no filter", () => {
    state.benchmarkResults = { benchmarks: [], runs: [] };
    const node = parse(benchmarkPanel());
    expect(node.textContent).toContain("Create your first benchmark");
    expect(node.querySelector('[data-input="lab-search"]')).toBeNull();
  });
});

describe("queue-card long-suite rendering", () => {
  it("draws every slice when the suite fits under the cap", () => {
    state.hiddenBenchmarkRunIds = new Set();
    state.showHiddenBenchmarkRuns = false;
    state.comparisonRunIds = [];
    state.benchmarkResults = {
      benchmarks: [],
      runs: [
        {
          ...SAMPLE_RUN,
          run_id: "q",
          status: "running",
          metadata: { task_count: 20 },
          task_runs: Array.from({ length: 20 }, (_, i) => ({ task_id: `t${i}`, target_agent: "gpt-4o", passed: true })),
        },
      ],
    };
    const card = parse(benchmarkPanel()).querySelector(".queue-card");
    // No fold note: 20 slices is under the 40-slice cap.
    expect(card.querySelectorAll(".bm-slice")).toHaveLength(20);
    expect(card.querySelector(".bm-slice:last-child").getAttribute("title")).toContain("passed");
  });
});

describe("Lab section jump chips", () => {
  // The Lab is one vertical stack — Queue → Definitions → Recent runs — so
  // with a real catalog the results sit below the fold with no affordance
  // but raw scrolling (the operator's "annoying to get to the results
  // page"). The header carries jump chips: one per rendered section, in
  // panel order. A chip scrolls its section to the top of the pane and
  // moves focus with it, so keyboard and screen-reader users land ON the
  // section instead of stranded above it.
  beforeEach(() => {
    state.loading = false;
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "oxmark-14", name: "OxMark 14", tasks: [] }],
      runs: [{ ...SAMPLE_RUN }],
    };
    state.hiddenBenchmarkRunIds = new Set();
    state.showHiddenBenchmarkRuns = false;
    state.showOlderBenchmarkRuns = false;
    state.comparisonRunIds = [];
    state.cardMenu = null;
    state.centerTab = "benchmarks";
    state.viewMode = "chat";
  });

  function mountPanel() {
    renderChat();
    return document.querySelector("#chatWorkspace");
  }

  it("offers one chip per rendered section, in panel order", () => {
    const root = mountPanel();
    const chips = [...root.querySelectorAll('[data-action="lab-jump"]')];
    // Definitions-first order: the suites are what the tab is FOR (pick, run,
    // edit), so they open the panel; runs are their evidence; the leaderboard
    // is a derived average and closes the panel.
    expect(chips.map((c) => c.dataset.target)).toEqual(["lab-definitions", "lab-recent-runs", "lab-leaderboard"]);
    expect(chips[0].textContent).toContain("Definitions");
    expect(chips[1].textContent).toContain("Recent runs");
    expect(chips[2].textContent).toContain("Leaderboard");
  });

  it("names the Queue when a run is active", () => {
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "oxmark-14", name: "OxMark 14", tasks: [] }],
      runs: [{ ...SAMPLE_RUN, status: "running" }],
    };
    const root = mountPanel();
    const chips = [...root.querySelectorAll('[data-action="lab-jump"]')];
    expect(chips.map((c) => c.dataset.target)).toEqual(["lab-definitions", "lab-queue", "lab-recent-runs"]);
  });

  it("renders no chips before data lands", () => {
    state.loading = true;
    state.benchmarkResults = { benchmarks: [], runs: [] };
    const root = mountPanel();
    expect(root.querySelector('[data-action="lab-jump"]')).toBeNull();
  });

  it("targets sections that carry the matching ids", () => {
    const root = mountPanel();
    for (const target of ["lab-definitions", "lab-recent-runs"]) {
      expect(root.querySelector(`#${target}`)).not.toBeNull();
    }
  });

  it("scrolls the section into view and moves focus with the jump", () => {
    const root = mountPanel();
    const recent = root.querySelector("#lab-recent-runs");
    const scrolls = [];
    const focuses = [];
    recent.scrollIntoView = (arg) => scrolls.push(arg);
    recent.focus = (arg) => focuses.push(arg);
    root.querySelector('[data-action="lab-jump"][data-target="lab-recent-runs"]').click();
    expect(scrolls).toEqual([{ block: "start" }]);
    expect(focuses).toEqual([{ preventScroll: true }]);
  });
});
