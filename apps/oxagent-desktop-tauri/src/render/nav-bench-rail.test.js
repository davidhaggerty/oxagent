// The Bench view's rail: run → cells, in the same reading-list shape as the
// chat thread rail.
//
// It replaces the thread list in this tab rather than sitting beside it — the
// Bench view has no chat, so a chat thread list there would be a door to
// somewhere else — and each row opens that cell's transcript (a cell IS a
// session, see render/chat.js::cellTranscriptTab).

import { describe, it, expect, beforeEach } from "vitest";
import { state, parse } from "../test/_harness.js";
import { benchmarkRail, renderSidebar } from "./nav.js";

const sidebarEl = () => document.querySelector("#threadSidebar");

const RUN = {
  run_id: "run-1",
  benchmark_id: "visual",
  status: "running",
  label: "jade-pagoda-garden",
  target_agents: ["deepseek_flash"],
  updated_at: "2026-10-18T01:00:00Z",
  metadata: {
    task_count: 2,
    // The garden cell is in flight right now — the stamp the runner leaves.
    current_cells: [{ ordinal: 1, task_id: "garden", task_name: "Garden", target: "deepseek_flash" }],
  },
  task_runs: [
    { task_run_id: "c1", task_id: "pagoda", target_agent: "deepseek_flash", model: "deepseek-flash", passed: true },
  ],
  passed: 1,
  failed: 0,
};

beforeEach(() => {
  state.centerTab = "benchmarks";
  state.benchmarkResults = {
    benchmarks: [
      {
        benchmark_id: "visual",
        name: "Jade Pagoda",
        tasks: [
          { task_id: "pagoda", name: "Pagoda scene" },
          { task_id: "garden", name: "Garden" },
        ],
      },
    ],
    runs: [RUN],
  };
});

describe("bench sidebar rail", () => {
  it("lists the run and the cells it executed", () => {
    const node = parse(benchmarkRail());
    expect(node.textContent).toContain("jade-pagoda-garden");
    // One row per cell (task × model), not one per task.
    expect(node.querySelectorAll(".bench-rail-cell")).toHaveLength(2);
    expect(node.querySelector(".bench-rail-cell.is-passed")).not.toBeNull();
  });

  it("the list role rides a wrapper, not the interactive cell (a11y)", () => {
    // axe aria-allowed-role: a <button> must not carry role="listitem" — the
    // list's item role belongs to a non-interactive wrapper and the button
    // stays a button (the same wrapper fix the definition grid's cards got).
    const node = parse(benchmarkRail());
    const cell = node.querySelector(".bench-rail-cell");
    expect(cell.getAttribute("role")).toBeNull();
    const item = cell.closest('[role="listitem"]');
    expect(item).not.toBeNull();
    expect(item.parentElement.classList.contains("bench-rail-cells")).toBe(true);
  });

  it("the groups ride the chat list's width contract", () => {
    // minmax(0, 1fr) + overflow-x hidden is what lets a nowrap title
    // ellipsize; rendering the run groups bare re-created the sidebar-edge
    // blowout the chat list's wrapper exists to kill.
    const node = parse(benchmarkRail());
    expect(node.querySelector(".rail-section-list.bench-rail-list")).not.toBeNull();
  });

  it("a run head carries the chat rail's time affordances", () => {
    const node = parse(benchmarkRail());
    const time = node.querySelector(".bench-rail-run-head time");
    expect(time).not.toBeNull();
    // Compact rail label visible, full instant one hover away.
    expect(time.textContent.trim()).not.toBe("");
    expect(time.getAttribute("title")).toContain("2026");
  });

  it("a cell row splits task and model into two slots", () => {
    const node = parse(benchmarkRail());
    const row = node.querySelector(".bench-rail-cell.is-passed");
    // The task keeps the row's width; the model sits in its own right lane —
    // the joined "task · model" string clipped mid-model-word on a narrow rail.
    expect(row.querySelector(".bench-rail-cell-task")?.textContent).toBe("Pagoda scene");
    expect(row.querySelector(".bench-rail-cell-model")?.textContent).toBe("deepseek-flash");
  });

  it("a live run wears the live count and its in-flight cell pulses", () => {
    const node = parse(benchmarkRail());
    // A running run's count is a status, not a fraction…
    expect(node.querySelector(".bench-rail-count.is-live")?.textContent).toContain("running");
    expect(node.querySelector(".bench-rail-run.is-live")).not.toBeNull();
    // …and the cell in flight is announced as current.
    const running = node.querySelector(".bench-rail-cell.is-running");
    expect(running).not.toBeNull();
    expect(running.getAttribute("aria-current")).toBe("true");
    expect(running.getAttribute("title")).toContain("running now");
  });

  it("a terminal run's count is the pass fraction and no cell is current", () => {
    state.benchmarkResults = {
      ...state.benchmarkResults,
      runs: [{
        ...RUN,
        status: "completed",
        passed: 1,
        failed: 1,
        // A finished run carries no in-flight stamp.
        metadata: { task_count: 2 },
      }],
    };
    const node = parse(benchmarkRail());
    expect(node.querySelector(".bench-rail-count.is-live")).toBeNull();
    expect(node.querySelector(".bench-rail-count")?.textContent).toContain("1/2");
    expect(node.querySelector('[aria-current="true"]')).toBeNull();
  });

  it("the cell the bench pane is reading wears the watched ring", () => {
    state.viewMode = "benchmark-cell";
    state.benchTranscript = { sessionId: "benchmark-task:run-1:0:0:s0", title: "", meta: "", messages: [], loading: false, error: null, runId: null };
    const node = parse(benchmarkRail());
    const watched = node.querySelector(".bench-rail-cell.is-watched");
    expect(watched).not.toBeNull();
    expect(watched.getAttribute("data-session")).toBe("benchmark-task:run-1:0:0:s0");
    // Only the pane's cell is ringed.
    expect(node.querySelectorAll(".bench-rail-cell.is-watched")).toHaveLength(1);
  });

  it("a cell row carries the run the cell belongs to", () => {
    // The cell row opens the cell pane, and the pane's second line comes from
    // this row's meta. The model belongs to the pane's title, so the meta
    // names the run: the operator's own label, else its suite.
    const node = parse(benchmarkRail());
    const row = node.querySelector(".bench-rail-cell");
    expect(row.getAttribute("data-meta")).toBe("jade-pagoda-garden");
    // The title still names the cell (the task and the model).
    expect(row.getAttribute("data-title")).toBe("Pagoda scene · deepseek-flash");
  });

  it("an unlabelled run's cell row names the suite the run belongs to", () => {
    state.benchmarkResults = {
      ...state.benchmarkResults,
      runs: [{ ...RUN, label: undefined }],
    };
    const node = parse(benchmarkRail());
    const row = node.querySelector(".bench-rail-cell");
    // The model's already in the title, so the run's line says the suite.
    expect(row.getAttribute("data-meta")).toBe("visual");
  });

  it("a run head names the run the way the comparison names it", () => {
    // The rail had its OWN copy of the run's identity — the label, else the
    // SUITE, else the id — so every unlabelled run of a suite wore the
    // suite's name: two runs of one suite read the same in the one list the
    // operator reads to pick a run. The head reads the shared identity now
    // (the operator's label, else the model it measured, else the suite).
    state.benchmarkResults = {
      ...state.benchmarkResults,
      runs: [
        {
          ...RUN,
          run_id: "run-a",
          label: undefined,
          target_agents: ["gpt5"],
          task_runs: [{ task_run_id: "c1", task_id: "pagoda", target_agent: "gpt5", model: "gpt-5", passed: true }],
        },
        {
          ...RUN,
          run_id: "run-b",
          label: undefined,
          target_agents: ["claude4"],
          task_runs: [{ task_run_id: "c2", task_id: "pagoda", target_agent: "claude4", model: "claude-4", passed: true }],
        },
      ],
    };
    const node = parse(benchmarkRail());
    const heads = [...node.querySelectorAll(".bench-rail-run-head strong")].map((el) => el.textContent.trim());
    expect(heads).toEqual(["gpt-5", "claude-4"]);
    // The hover names the whole identity, not just the head's word.
    expect(node.querySelector(".bench-rail-run-head strong").getAttribute("title")).toContain("visual");
  });

  it("no watched ring when the pane is not open", () => {
    state.viewMode = "chat";
    state.benchTranscript = { sessionId: "benchmark-task:run-1:0:0", title: "", meta: "", messages: [], loading: false, error: null, runId: null };
    expect(parse(benchmarkRail()).querySelector(".bench-rail-cell.is-watched")).toBeNull();
  });

  it("a cell row opens that cell's transcript", () => {
    const node = parse(benchmarkRail());
    const row = node.querySelector('[data-action="open-benchmark-cell"]');
    // A run with samples > 1 executes each sample in its own session; the pane
    // follows the first sample, because the plain cell id is an empty shell.
    expect(row.getAttribute("data-session")).toBe("benchmark-task:run-1:0:0:s0");
    expect(row.getAttribute("data-title")).toContain("Pagoda scene");
    expect(row.getAttribute("data-title")).toContain("deepseek-flash");
  });

  it("a running cell's row tells the pane it is live", () => {
    // The row is painted a beat before the cell's run registers. Without this
    // stamp the pane's opening read finds no active run and it never polls
    // again — the frozen transcript this pair of attributes exists to kill.
    const node = parse(benchmarkRail());
    const running = node.querySelector(".bench-rail-cell.is-running");
    expect(running).not.toBeNull();
    expect(running.getAttribute("data-live")).toBe("1");
    expect(node.querySelector(".bench-rail-cell.is-passed").getAttribute("data-live")).toBe("0");
  });

  it("a single-execution run opens the plain cell session", () => {
    state.benchmarkResults = {
      ...state.benchmarkResults,
      runs: [{ ...RUN, metadata: { task_count: 2, samples: 1 } }],
    };
    const row = parse(benchmarkRail()).querySelector('[data-action="open-benchmark-cell"]');
    expect(row.getAttribute("data-session")).toBe("benchmark-task:run-1:0:0");
  });

  it("says so plainly when there is nothing to read", () => {
    state.benchmarkResults = { benchmarks: [], runs: [] };
    const node = parse(benchmarkRail());
    expect(node.textContent).toContain("No runs yet.");
    expect(node.querySelectorAll(".bench-rail-cell")).toHaveLength(0);
  });
});

// The rail is only useful if the SIDEBAR renders it. Testing `benchmarkRail()`
// alone could not see that `renderSidebar()` gated its body on the chat tab, so
// the rail was dead code: the pane had a rail, and the operator had an empty
// column. These drive the real entry point.
describe("bench rail through renderSidebar", () => {
  /// `renderSidebar` short-circuits on a content signature; a per-test token in
  /// the search field (which is part of it) guarantees a repaint.
  let token = 0;
  const paint = () => {
    state.search = `sig-${(token += 1)}`;
    renderSidebar();
  };

  beforeEach(() => {
    state.sessions = [];
    state.loading = false;
    state.terminalOpen = false;
    state.menuOpen = false;
    state.cardMenu = null;
  });

  it("renders the rail on the Bench tab", () => {
    state.centerTab = "benchmarks";
    paint();
    const el = sidebarEl();
    expect(el.textContent).toContain("jade-pagoda-garden");
    expect(el.querySelectorAll(".bench-rail-cell")).toHaveLength(2);
    expect(el.querySelector('[data-action="open-benchmark-cell"]')).not.toBeNull();
  });

  it("keeps the rail off the other tabs", () => {
    state.centerTab = "analytics";
    paint();
    expect(sidebarEl().querySelectorAll(".bench-rail-cell")).toHaveLength(0);
    // Analytics has no body at all — no thread list, no rail.
    expect(sidebarEl().querySelector('[data-input="search"]')).toBeNull();

    state.centerTab = "chat";
    paint();
    expect(sidebarEl().querySelectorAll(".bench-rail-cell")).toHaveLength(0);
    // Chat keeps its own thread list.
    expect(sidebarEl().querySelector('[data-input="search"]')).not.toBeNull();
  });

  it("repaints when a run's cells advance, without any session moving", () => {
    state.centerTab = "benchmarks";
    paint();
    expect(sidebarEl().querySelectorAll(".bench-rail-cell")).toHaveLength(2);

    // The same run, one cell further along: no session field changes, so only
    // the bench fingerprint in the signature can bring this paint through.
    state.benchmarkResults = {
      ...state.benchmarkResults,
      runs: [
        {
          ...RUN,
          status: "completed",
          task_runs: [
            ...RUN.task_runs,
            { task_run_id: "c2", task_id: "garden", target_agent: "deepseek_flash", passed: false },
          ],
        },
      ],
    };
    renderSidebar();
    expect(sidebarEl().querySelectorAll(".bench-rail-cell")).toHaveLength(2);
    expect(sidebarEl().querySelector(".bench-rail-cell.is-failed")).not.toBeNull();
  });
});
