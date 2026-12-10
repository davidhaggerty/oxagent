// Benchmark-run action tests: the right-click context menu on run cards (View
// Scorecard / Re-run / Compare / Rename / Delete), the rename-benchmark-run
// submit, and the run-card delete-via-context-menu flow. The definition-card
// context-menu items live in render/benchmarks/definition.test.js. Moved here
// from the former test/ux.test.js.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock, SAMPLE_RUN } from "../test/_harness.js";
import { renderChat } from "../render.js";
import "../actions.js";

describe("the run's delete sheet names the run it deletes", () => {
  // The lab panel holds MANY runs; a confirm that says only "this benchmark
  // run" does not say which one is about to go. The sheet names the run the
  // way the card does — its model, its suite, when it started.
  beforeEach(() => {
    invokeMock.mockReset();
    state.contextMenu = null;
    state.comparisonRunIds = [];
    state.centerTab = "benchmarks";
    state.viewMode = "chat";
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "oxmark-14", name: "OxMark 14", tasks: [] }],
      runs: [
        {
          ...SAMPLE_RUN,
          run_id: "run-123",
          benchmark_id: "oxmark-14",
          task_runs: [{ task_id: "t-one", passed: true, model: "probe-model" }],
        },
      ],
    };
    document.querySelector("#threadContextMenu")?.remove();
  });

  it("names the model the run measured and the suite it belongs to", () => {
    renderChat();
    const root = document.querySelector("#chatWorkspace");
    root.querySelector('[data-context="benchmark-run"][data-run="run-123"]')
      .dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, clientX: 50, clientY: 50 }));
    document.querySelector("#threadContextMenu button[data-action='delete-benchmark-run']").click();
    const sheet = document.querySelector("#modal").textContent;
    expect(sheet).toContain("probe-model");
    expect(sheet).toContain("oxmark-14");
    // Never the old unnamed sentence.
    expect(sheet).not.toContain("This benchmark run and its scorecard");
  });

  it("names the operator's own label when the run carries one", () => {
    state.benchmarkResults.runs[0].label = "baseline arm";
    renderChat();
    const root = document.querySelector("#chatWorkspace");
    root.querySelector('[data-context="benchmark-run"][data-run="run-123"]')
      .dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, clientX: 50, clientY: 50 }));
    document.querySelector("#threadContextMenu button[data-action='delete-benchmark-run']").click();
    const sheet = document.querySelector("#modal").textContent;
    expect(sheet).toContain("baseline arm");
  });
});

describe("right-click context menu — benchmark run cards", () => {
  // Regression: right-click only worked on thread cards. Benchmark run cards
  // now carry data-context so the same menu machinery serves every pane.
  beforeEach(() => {
    invokeMock.mockReset();
    state.contextMenu = null;
    state.comparisonRunIds = [];
    state.centerTab = "benchmarks";
    state.viewMode = "chat";
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "oxmark-14", name: "OxMark 14", tasks: [] }],
      runs: [{ ...SAMPLE_RUN }],
    };
    document.querySelector("#threadContextMenu")?.remove();
  });

  // Mounts the benchmark panel into the live DOM so delegated document-level
  // listeners (contextmenu/click) receive bubbled events. parse() alone yields a
  // detached fragment whose events never reach document.
  function mountPanel() {
    renderChat();
    return document.querySelector("#chatWorkspace");
  }

  it("renders View Scorecard / Re-run / Compare / Delete for a benchmark run card", () => {
    const root = mountPanel();
    const card = root.querySelector('[data-context="benchmark-run"][data-run="run-123"]');
    expect(card).not.toBeNull();
    card.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, clientX: 50, clientY: 50 }));
    const menu = document.querySelector("#threadContextMenu");
    expect(menu).not.toBeNull();
    const actions = [...menu.querySelectorAll("button")].map((b) => b.dataset.action);
    expect(actions).toEqual(["scorecard", "open-run-compare", "rename-benchmark-run", "rerun-benchmark", "add-to-comparison", "hide-benchmark-run", "delete-benchmark-run"]);
    expect(menu.querySelector('button[data-action="delete-benchmark-run"]').classList.contains("danger")).toBe(true);
  });

  it("offers Remove from comparison when the right-clicked run is already selected", () => {
    state.comparisonRunIds = ["run-123"];
    const root = mountPanel();
    root.querySelector('[data-context="benchmark-run"][data-run="run-123"]')
      .dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, clientX: 50, clientY: 50 }));
    const menu = document.querySelector("#threadContextMenu");
    expect(menu.querySelector('[data-action="remove-from-comparison"]')).not.toBeNull();
    expect(menu.querySelector('[data-action="add-to-comparison"]')).toBeNull();
  });

  it("dispatches delete-benchmark-run from the context menu after confirmation", () => {
    invokeMock.mockImplementation(() => new Promise(() => {}));
    const root = mountPanel();
    root.querySelector('[data-context="benchmark-run"][data-run="run-123"]')
      .dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, clientX: 50, clientY: 50 }));
    document.querySelector("#threadContextMenu button[data-action='delete-benchmark-run']").click();
    document.querySelector('#modal form[data-form="confirm"]').dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    expect(invokeMock).toHaveBeenCalledWith("gateway_request", expect.objectContaining({
      path: "/api/v1/benchmark-runs/run-123",
      method: "DELETE",
    }));
  });

  it("purges a deleted run from the comparison set", () => {
    invokeMock.mockImplementation(() => new Promise(() => {}));
    state.comparisonRunIds = ["run-123", "run-456"];
    const root = mountPanel();
    root.querySelector('[data-context="benchmark-run"][data-run="run-123"]')
      .dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, clientX: 50, clientY: 50 }));
    document.querySelector("#threadContextMenu button[data-action='delete-benchmark-run']").click();
    document.querySelector('#modal form[data-form="confirm"]').dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    // The Lab comparison bar must not keep counting a run that was deleted.
    expect(state.comparisonRunIds).toEqual(["run-456"]);
  });

  it("opens a rename modal and PATCHes the label on submit", () => {
    invokeMock.mockImplementation(() => Promise.resolve({ run_id: "run-123", label: "release candidate" }));
    const root = mountPanel();
    root.querySelector('[data-context="benchmark-run"][data-run="run-123"]')
      .dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, clientX: 50, clientY: 50 }));
    document.querySelector("#threadContextMenu button[data-action='rename-benchmark-run']").click();
    const form = document.querySelector('#modal form[data-form="rename-benchmark-run"]');
    expect(form).not.toBeNull();
    // The hidden run_id + the visible label input.
    expect(form.querySelector('input[name="run_id"]').value).toBe("run-123");
    // The label input is the first focusable control (the hidden run_id was
    // moved after it) so focus lands on it on open — no extra click needed.
    const labelInput = form.querySelector('input[name="label"]');
    expect(labelInput).toBe(document.activeElement);
    labelInput.value = "release candidate";
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    expect(invokeMock).toHaveBeenCalledWith("gateway_request", expect.objectContaining({
      path: "/api/v1/benchmark-runs/run-123",
      method: "PATCH",
      body: JSON.stringify({ label: "release candidate" }),
    }));
  });

  it("clamps the menu position so a right-click near the viewport edge stays on-screen", () => {
    const root = mountPanel();
    root.querySelector('[data-context="benchmark-run"][data-run="run-123"]')
      .dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, clientX: 99999, clientY: 99999 }));
    const menu = document.querySelector("#threadContextMenu");
    // Parsed as floats; both must be bounded below the viewport size.
    expect(Number(menu.style.left.replace("px", ""))).toBeLessThan(window.innerWidth);
    expect(Number(menu.style.top.replace("px", ""))).toBeLessThan(window.innerHeight);
  });
});

describe("retry-receipt — re-fetches a failed receipt inline", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    state.receiptCache = {};
    state.loadingReceipts = new Set();
    state.receiptErrors = {};
    state.expandedTaskRuns = new Set();
    state.toasts = [];
  });

  it("re-fetches the receipt and clears the inline error on success", async () => {
    // The proxy returns { status, body }; the endpoint wraps the receipt in a
    // ReceiptResponse ({ receipt }). A bare object mock would resolve to the
    // gateway's empty-body {} fallback and store {}. Return the real shape.
    invokeMock.mockImplementation(() => Promise.resolve({ status: 200, body: JSON.stringify({ receipt: { final_response: "READY" } }) }));
    state.receiptErrors["r1"] = "failed once";
    const { clicks } = await import("./benchmark-runs.js");
    clicks["retry-receipt"]({ target: { dataset: { receipt: "r1", task: "tr-1" } } });
    await vi.waitFor(() => expect(state.receiptCache["r1"]).toBeDefined());
    expect(state.receiptCache["r1"].final_response).toBe("READY");
    expect(state.receiptErrors["r1"]).toBeUndefined();
    expect(state.loadingReceipts.has("r1")).toBe(false);
  });

  it("keeps the inline error when the retry also fails", async () => {
    invokeMock.mockRejectedValue(new Error("still down"));
    state.receiptErrors["r1"] = "failed once";
    const { clicks } = await import("./benchmark-runs.js");
    clicks["retry-receipt"]({ target: { dataset: { receipt: "r1", task: "tr-1" } } });
    await vi.waitFor(() => expect(state.loadingReceipts.has("r1")).toBe(false));
    expect(state.receiptErrors["r1"]).toBe("still down");
  });
});

describe("benchmark fetch-failure state", () => {
  // Regression: a failed /api/v1/benchmark-results fetch left
  // state.benchmarkResults at its initial {benchmarks: [], runs: []}, so the
  // lab rendered benchmarkWelcome() — "Create your first benchmark" over a
  // broken load, with only the global banner signaling trouble. The lab now
  // shows its own retryable error state instead.
  beforeEach(() => {
    state.centerTab = "benchmarks";
    state.viewMode = "chat";
    state.benchmarkResults = { benchmarks: [], runs: [] };
    state.benchmarkAuthoring = null;
    state.benchmarksError = "gateway unreachable";
    document.querySelector("#threadContextMenu")?.remove();
  });

  it("shows an error + Retry instead of the fresh-account welcome", () => {
    renderChat();
    const root = document.querySelector("#chatWorkspace");
    expect(root.textContent).toContain("Couldn't load benchmark data");
    expect(root.textContent).toContain("gateway unreachable");
    expect(root.querySelector('[data-action="retry-benchmarks"]')).not.toBeNull();
    expect(root.textContent).not.toContain("Create your first benchmark");
  });
});

describe("score-orb denominator disclosure", () => {
  beforeEach(() => {
    state.centerTab = "benchmarks";
    state.viewMode = "chat";
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "oxmark-14", name: "OxMark 14", tasks: [] }],
      runs: [{ ...SAMPLE_RUN }],
    };
    // The delete-flow tests above hide run-123 in the localStorage-backed set;
    // visibleBenchmarkRuns() would filter the card out otherwise.
    state.hiddenBenchmarkRunIds = new Set();
    state.showHiddenBenchmarkRuns = false;
    state.benchmarksError = null;
    document.querySelector("#threadContextMenu")?.remove();
  });

  it("carries the scored-task denominator in the orb title", () => {
    renderChat();
    const root = document.querySelector("#chatWorkspace");
    const orb = root.querySelector('.benchmark-run-card[data-run="run-123"] .score-orb');
    expect(orb).not.toBeNull();
    // SAMPLE_RUN: score 0.71 → 71%, passed 10 + failed 4 → 14 scored tasks.
    expect(orb.getAttribute("title")).toBe("71% — 14 scored tasks");
  });
});

describe("cancel-benchmark — the running-run confirm", () => {
  // The app confirms every expensive stop (stop-swarm, stop-router); a
  // RUNNING benchmark cancel is the same class — a misclick on the queue
  // card's red Cancel (beside "Details") must not kill an in-flight run
  // without an ask. A queued cancel has nothing in flight, so it stays
  // one click.
  beforeEach(() => {
    invokeMock.mockReset();
    state.benchmarkResults = {
      benchmarks: [],
      runs: [{ ...SAMPLE_RUN, run_id: "run-live", status: "running", started_at: "2026-06-20T01:00:00Z" }],
    };
    state.toasts = [];
    document.querySelector("#modalContent").innerHTML = "";
  });

  it("confirms before cancelling a RUNNING run — then POSTs on confirm", async () => {
    const { popPendingConfirm } = await import("../render.js");
    const { clicks } = await import("./benchmark-runs.js");
    clicks["cancel-benchmark"]({ target: { dataset: { run: "run-live" } } });
    expect(document.querySelector("#modalContent").textContent).toContain("Cancel benchmark run?");
    expect(document.querySelector("#modalContent").textContent).toContain("Cells already scored stay recorded");
    // Nothing fired before the confirm.
    expect(invokeMock.mock.calls.some((c) => c[0] === "gateway_request")).toBe(false);
    const onConfirm = popPendingConfirm();
    expect(onConfirm).toBeTruthy();
    onConfirm();
    await Promise.resolve();
    await Promise.resolve();
    const call = invokeMock.mock.calls.find((c) => c[0] === "gateway_request");
    expect(call).toBeTruthy();
    expect(call[1].path).toBe("/api/v1/benchmark-runs/run-live/cancel");
    expect(call[1].method).toBe("POST");
  });

  it("cancels a QUEUED run in one click — nothing is in flight to protect", async () => {
    state.benchmarkResults.runs[0].status = "queued";
    const { clicks } = await import("./benchmark-runs.js");
    clicks["cancel-benchmark"]({ target: { dataset: { run: "run-live" } } });
    await Promise.resolve();
    await Promise.resolve();
    const call = invokeMock.mock.calls.find((c) => c[0] === "gateway_request");
    expect(call).toBeTruthy();
    expect(call[1].path).toBe("/api/v1/benchmark-runs/run-live/cancel");
    // No confirm modal was raised.
    expect(document.querySelector("#modalContent").textContent).not.toContain("Cancel benchmark run?");
  });
});

describe("retry-benchmark-cell — re-run one failed cell where it belongs", () => {
  // A cell that died of an infrastructure fault is the one thing worth
  // re-running, and it re-runs INSIDE its run (that is what keeps a multi-model
  // comparison whole). It spends a cell's worth of tokens, so it asks first and
  // names the cell — never a bare "Retry?" over a grid of different models.
  beforeEach(() => {
    invokeMock.mockReset();
    state.toasts = [];
    document.querySelector("#modalContent").innerHTML = "";
  });

  it("confirms, naming the cell, then POSTs the cell's own retry route", async () => {
    const { popPendingConfirm } = await import("../render.js");
    const { clicks } = await import("./benchmark-runs.js");
    clicks["retry-benchmark-cell"]({
      target: {
        dataset: {
          run: "run-jade",
          taskRun: "tr-qwen",
          task: "sunlit_voxel_garden",
          model: "qwen3-6-35b",
        },
      },
    });
    const modal = document.querySelector("#modalContent").textContent;
    expect(modal).toContain("Retry this cell?");
    expect(modal).toContain("sunlit_voxel_garden · qwen3-6-35b");
    expect(modal).toContain("The other cells keep their results");
    // Nothing fired before the confirm.
    expect(invokeMock.mock.calls.some((c) => c[0] === "gateway_request")).toBe(false);

    const onConfirm = popPendingConfirm();
    expect(onConfirm).toBeTruthy();
    onConfirm();
    await Promise.resolve();
    await Promise.resolve();
    const call = invokeMock.mock.calls.find((c) => c[0] === "gateway_request");
    expect(call).toBeTruthy();
    expect(call[1].path).toBe("/api/v1/benchmark-runs/run-jade/tasks/tr-qwen/retry");
    expect(call[1].method).toBe("POST");
  });

  it("does nothing without a run and cell to address", async () => {
    const { clicks } = await import("./benchmark-runs.js");
    clicks["retry-benchmark-cell"]({ target: { dataset: { run: "run-jade" } } });
    expect(document.querySelector("#modalContent").textContent).not.toContain("Retry this cell?");
    expect(invokeMock.mock.calls.some((c) => c[0] === "gateway_request")).toBe(false);
  });
});

describe("filter-benchmark-failures — the run story's buckets filter the task list", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    state.centerTab = "benchmarks";
    state.viewMode = "chat";
    state.benchmarkFailureFilter = null;
    state.benchmarkResults = { benchmarks: [], runs: [] };
  });

  it("narrows to the clicked cause, and a second click on it brings the list back", async () => {
    const { clicks } = await import("./benchmark-runs.js");
    clicks["filter-benchmark-failures"]({ target: { dataset: { kind: "timeout" } } });
    expect(state.benchmarkFailureFilter).toBe("timeout");
    clicks["filter-benchmark-failures"]({ target: { dataset: { kind: "timeout" } } });
    expect(state.benchmarkFailureFilter).toBeNull();
  });

  it("'show all' clears the filter", async () => {
    const { clicks } = await import("./benchmark-runs.js");
    state.benchmarkFailureFilter = "timeout";
    clicks["filter-benchmark-failures"]({ target: { dataset: { kind: "" } } });
    expect(state.benchmarkFailureFilter).toBeNull();
  });
});

describe("open-run-task — a comparison cell's way onward", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    state.centerTab = "benchmarks";
    state.viewMode = "comparison";
    state.expandedTaskRuns = new Set();
    state.selectedBenchmarkRunId = null;
    state.benchmarkResults = { benchmarks: [], runs: [] };
  });

  it("opens that run's scorecard with the task's row expanded", async () => {
    const { clicks } = await import("./benchmark-runs.js");
    clicks["open-run-task"]({ target: { dataset: { run: "run-way", task: "tr-way-2", receipt: "" } } });
    expect(state.selectedBenchmarkRunId).toBe("run-way");
    expect(state.viewMode).toBe("benchmark-detail");
    // The row the operator clicked is open — the jump lands on the evidence,
    // not on a list they must re-scan.
    expect(state.expandedTaskRuns.has("tr-way-2")).toBe(true);
  });

  it("opens the run even when the cell names no task", async () => {
    const { clicks } = await import("./benchmark-runs.js");
    clicks["open-run-task"]({ target: { dataset: { run: "run-way", task: "", receipt: "" } } });
    expect(state.selectedBenchmarkRunId).toBe("run-way");
    expect(state.expandedTaskRuns.size).toBe(0);
  });

  it("does nothing without a run", async () => {
    const { clicks } = await import("./benchmark-runs.js");
    clicks["open-run-task"]({ target: { dataset: { run: "", task: "tr-way-2" } } });
    expect(state.selectedBenchmarkRunId).toBeNull();
    expect(state.viewMode).toBe("comparison");
  });
});

describe("the gallery names the run the way the comparison names it", () => {
  // The gallery — "This task across runs" — is opened FROM the comparison, but
  // it named each column with its OWN copy of the identity (the model first,
  // the operator's label third). Two runs of one model then wore the SAME
  // head, and the operator's own labels vanished one screen after the
  // comparison had shown them. The column reads the shared run identity now,
  // and the model rides beside it.
  beforeEach(() => {
    invokeMock.mockReset();
    state.comparisonRunIds = [];
    state.artifactGallery = null;
    state.centerTab = "benchmarks";
    state.viewMode = "chat";
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "oxmark-14", name: "OxMark 14", tasks: [] }],
      runs: [
        {
          ...SAMPLE_RUN,
          run_id: "run-a",
          benchmark_id: "oxmark-14",
          label: "baseline",
          task_runs: [{ task_id: "t-one", task_run_id: "cell-a", model: "probe-model" }],
        },
        {
          ...SAMPLE_RUN,
          run_id: "run-b",
          benchmark_id: "oxmark-14",
          label: "after-fix",
          task_runs: [{ task_id: "t-one", task_run_id: "cell-b", model: "probe-model" }],
        },
      ],
    };
  });

  async function openGallery() {
    const { clicks } = await import("./benchmark-runs.js");
    clicks["compare-task-artifacts"]({ target: { dataset: { benchmark: "oxmark-14", taskId: "t-one" } } });
    return state.artifactGallery;
  }

  it("names each column with the operator's own label, not the model", async () => {
    const gallery = await openGallery();
    expect(gallery.columns.map((c) => c.label).sort()).toEqual(["after-fix", "baseline"]);
    // The model rides beside the name: the gallery's axis is the model, so it
    // stays visible — the label names the run, the model says what it measured.
    expect(gallery.columns.map((c) => c.model).sort()).toEqual(["probe-model", "probe-model"]);
  });

  it("keeps the model as the name when the run carries no label", async () => {
    for (const run of state.benchmarkResults.runs) delete run.label;
    const gallery = await openGallery();
    expect(gallery.columns.map((c) => c.label)).toEqual(["probe-model", "probe-model"]);
  });
});

describe("the gallery explodes a multi-model run into per-model columns", () => {
  // A run with several model lanes (one suite, N models in flight together)
  // carries one task_run PER MODEL for each task. The opener read only the
  // FIRST matching cell, so the side-by-side compared one model against other
  // RUNS while the run's own remaining lanes — each with their own viewable
  // output — never appeared at all.
  beforeEach(() => {
    invokeMock.mockReset();
    state.comparisonRunIds = [];
    state.artifactGallery = null;
    state.centerTab = "benchmarks";
    state.viewMode = "chat";
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "jade-pagoda-garden-long", name: "Jade Pagoda", tasks: [] }],
      runs: [
        {
          ...SAMPLE_RUN,
          run_id: "run-multi",
          benchmark_id: "jade-pagoda-garden-long",
          label: "deepseek-flash, glm-5.3, glm-5.3-flash",
          task_runs: [
            { task_id: "sunlit_voxel_garden", task_run_id: "cell-deepseek", model: "deepseek-flash" },
            { task_id: "sunlit_voxel_garden", task_run_id: "cell-glm53", model: "glm-5.3" },
            { task_id: "sunlit_voxel_garden", task_run_id: "cell-glm53f", model: "glm-5.3-flash" },
          ],
        },
        {
          ...SAMPLE_RUN,
          run_id: "run-single",
          benchmark_id: "jade-pagoda-garden-long",
          label: "glm flash solo",
          task_runs: [
            { task_id: "sunlit_voxel_garden", task_run_id: "cell-solo", model: "glm-5.3-flash" },
          ],
        },
      ],
    };
  });

  async function openGallery() {
    const { clicks } = await import("./benchmark-runs.js");
    clicks["compare-task-artifacts"]({
      target: { dataset: { benchmark: "jade-pagoda-garden-long", taskId: "sunlit_voxel_garden" } },
    });
    return state.artifactGallery;
  }

  it("shows one column per model cell, not one per run", async () => {
    const gallery = await openGallery();
    expect(gallery.columns.map((c) => c.taskRunId)).toEqual([
      "cell-deepseek",
      "cell-glm53",
      "cell-glm53f",
      "cell-solo",
    ]);
  });

  it("names a multi-lane run's columns by the cell's model with the label beside it", async () => {
    const gallery = await openGallery();
    const multi = gallery.columns.filter((c) => c.runId === "run-multi");
    // The axis is the model, so the model is the name; the operator's own
    // Label rides beside it.
    expect(multi.map((c) => c.label)).toEqual(["deepseek-flash", "glm-5.3", "glm-5.3-flash"]);
    expect(multi.map((c) => c.model)).toEqual([
      "deepseek-flash, glm-5.3, glm-5.3-flash",
      "deepseek-flash, glm-5.3, glm-5.3-flash",
      "deepseek-flash, glm-5.3, glm-5.3-flash",
    ]);
    // A single-lane run keeps the naming: the run's own label.
    const solo = gallery.columns.find((c) => c.runId === "run-single");
    expect(solo.label).toBe("glm flash solo");
    expect(solo.model).toBe("glm-5.3-flash");
  });

  it("counts every cell honestly when the column cap truncates", async () => {
    // Two runs of four lanes each = 8 cells; the grid shows the newest 6 and
    // SAYS so instead of silently dropping the tail.
    for (const run of state.benchmarkResults.runs) {
      run.task_runs = ["a", "b", "c", "d"].map((lane, index) => ({
        task_id: "sunlit_voxel_garden",
        task_run_id: `${run.run_id}-cell-${index}`,
        model: `${run.run_id}-model-${index}`,
      }));
    }
    const gallery = await openGallery();
    expect(gallery.columns.length).toBe(6);
    expect(gallery.totalColumns).toBe(8);
  });
});

describe("the side-by-side opens on ONE run, not the suite's history", () => {
  // A definition accumulates runs. Clicking Compare inside a 3-model run asked
  // for those 3 cells; the unscoped view answered with every model that had
  // ever attempted the task — six columns from two runs, half of them cells the
  // operator was not looking at. Scope is now explicit, and each scope keeps its
  // own cell count so the chips state what the switch will show.
  beforeEach(() => {
    invokeMock.mockReset();
    state.comparisonRunIds = [];
    state.artifactGallery = null;
    state.centerTab = "benchmarks";
    state.viewMode = "chat";
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "jade-pagoda-garden", name: "Jade Pagoda", tasks: [] }],
      runs: [
        {
          ...SAMPLE_RUN,
          run_id: "run-here",
          benchmark_id: "jade-pagoda-garden",
          label: "lfm2.5, qwen3.6, ternary",
          task_runs: [
            { task_id: "sunlit_voxel_garden", task_run_id: "cell-lfm", model: "lfm2.5" },
            { task_id: "sunlit_voxel_garden", task_run_id: "cell-qwen", model: "qwen3.6" },
            { task_id: "sunlit_voxel_garden", task_run_id: "cell-ternary", model: "ternary" },
          ],
        },
        {
          ...SAMPLE_RUN,
          run_id: "run-older",
          benchmark_id: "jade-pagoda-garden",
          label: "deepseek-flash, glm-5.3-flash",
          task_runs: [
            { task_id: "sunlit_voxel_garden", task_run_id: "cell-deepseek", model: "deepseek-flash" },
            { task_id: "sunlit_voxel_garden", task_run_id: "cell-glm", model: "glm-5.3-flash" },
          ],
        },
      ],
    };
  });

  async function open(dataset) {
    const { clicks } = await import("./benchmark-runs.js");
    clicks["compare-task-artifacts"]({ target: { dataset } });
    return state.artifactGallery;
  }

  it("shows only the run the Compare button was clicked in", async () => {
    const gallery = await open({
      benchmark: "jade-pagoda-garden",
      taskId: "sunlit_voxel_garden",
      run: "run-here",
      scope: "run",
    });
    expect(gallery.scope).toBe("run");
    expect(gallery.runId).toBe("run-here");
    expect(gallery.columns.map((c) => c.taskRunId)).toEqual(["cell-lfm", "cell-qwen", "cell-ternary"]);
    // Both scopes' sizes ride along so the chips can promise what they switch to.
    expect(gallery.totalColumns).toBe(3);
    expect(gallery.allTotalColumns).toBe(5);
    expect(gallery.runTotalColumns).toBe(3);
  });

  it("keeps the whole history behind the explicit all-runs scope", async () => {
    const gallery = await open({
      benchmark: "jade-pagoda-garden",
      taskId: "sunlit_voxel_garden",
      run: "run-here",
      scope: "all",
    });
    expect(gallery.scope).toBe("all");
    expect(gallery.columns.map((c) => c.taskRunId)).toEqual([
      "cell-lfm",
      "cell-qwen",
      "cell-ternary",
      "cell-deepseek",
      "cell-glm",
    ]);
    // The run chip still knows which run "this run" means, even in the wide view.
    expect(gallery.runId).toBe("run-here");
    expect(gallery.runTotalColumns).toBe(3);
  });
});

describe("reviewScoreError — the human-review score input's contract", () => {
  const error = async (score) => {
    const { reviewScoreError } = await import("./benchmark-runs.js");
    return reviewScoreError(score);
  };

  it("accepts whole-number and one-decimal scores from 1 to 10", async () => {
    for (const score of [1, 6, 10, 7.2, 5.9, 6.0, 9.9]) {
      expect(await error(score), `${score} is a valid score`).toBeNull();
    }
  });

  it("refuses finer than a tenth, out of range, and non-numeric", async () => {
    for (const score of [7.25, 10.5, 0.9, 11, 0, -3, NaN, Infinity, "7.2", null]) {
      expect(await error(score), `${score} must be refused`).toBe(
        "Enter a score from 1 to 10 (one decimal place at most).",
      );
    }
  });
});


describe("task execution timing", () => {
  it("fetches timing on expand for the receipt's execution, not the benchmark run", async () => {
    state.viewMode = "benchmark-detail";
    state.selectedBenchmarkRunId = "run-123";
    state.expandedTaskRuns = new Set();
    state.receiptCache = {};
    state.benchmarkCellUsage = Object.create(null);
    state.loadingBenchmarkCellUsage = new Set();
    state.benchmarkResults = { benchmarks: [], runs: [{ ...SAMPLE_RUN, task_runs: [{
      run_id: "run-123", task_id: "reef", task_run_id: "cell-1", receipt_id: "oxloop:execution:1",
      status: "completed", total_tokens: 100, duration_ms: 30_000,
    }] }] };
    invokeMock.mockReset().mockImplementation(async (_command, { path }) => {
      const data = path.includes("flight-recorder/receipts") ? { receipt: { run_id: "execution:1" } }
        : path === "/api/v1/agent-runs/execution%3A1/usage" ? {
          usage: { decodeTokens: 80, decodeMs: 2000, decodeCalls: 1, calls: 1 }, calls: [{ ignored: true }],
        } : { artifacts: [] };
      return { status: 200, body: JSON.stringify(data) };
    });
    renderChat();
    const row = () => document.querySelector('[data-action="toggle-task-expand"][data-task="cell-1"]');
    row().click();
    await vi.waitFor(() => expect(document.querySelector(".task-execution-metrics")?.textContent).toContain("40 tok/s"));
    row().click();
    row().click();
    expect(invokeMock.mock.calls.filter(([, request]) => request?.path?.endsWith("/usage"))).toHaveLength(1);
    expect(state.benchmarkCellUsage["oxloop:execution:1"].calls).toBeUndefined();
  });
});
