// The side-by-side artifact gallery: one task, one column per run (model). The
// render is pure over `state.artifactGallery`, so these tests pin the states a
// reviewer actually sees — a preview, a run that never captured, a pending
// verdict with its two buttons, and a fetch failure — plus the empty case that
// must not read as "every model failed".

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat } from "../../test/_harness.js";
import { renderArtifactGallery } from "../../render/benchmarks/index.js";

const PREVIEW = "data:image/png;base64,AAAA";

function column(overrides = {}) {
  return {
    runId: "run-1",
    taskRunId: "cell-1",
    label: "qwen2.5-coder",
    loading: false,
    previewSrc: PREVIEW,
    previewPath: "pagoda.vox.json",
    error: null,
    artifacts: { captured: true, artifacts: [{ path: "pagoda.vox.json" }], passed: true },
    ...overrides,
  };
}

describe("renderArtifactGallery", () => {
  beforeEach(() => {
    state.artifactGallery = null;
    state.error = null;
  });

  it("opens an HTML page without requiring a raster preview", () => {
    state.artifactGallery = {
      benchmarkId: "pagoda-scene", taskId: "chinese_pagoda_page",
      columns: [column({ previewSrc: null, previewPath: null, artifacts: {
        captured: true, artifacts: [{ path: "pagoda.html", mime: "text/html" }], reviewState: "pending",
      } })],
    };
    renderArtifactGallery();
    const open = chat.querySelector('[data-action="open-artifact-canvas"]');
    expect(open?.dataset).toMatchObject({ run: "run-1", taskRun: "cell-1", path: "pagoda.html" });
    expect(chat.textContent).not.toContain("No renderable artifact");
    expect(chat.textContent).toContain("1 with an artifact");
  });

  it("explains how to open it when no task was chosen", () => {
    renderArtifactGallery();
    expect(chat.textContent).toContain("Open this view from a task row");
  });

  it("renders one column per run, with the preview and the verdict", () => {
    state.artifactGallery = {
      benchmarkId: "visual-voxel",
      taskId: "pagoda_five_tier",
      columns: [column(), column({ runId: "run-2", taskRunId: "cell-2", label: "glm-4.6" })],
    };
    renderArtifactGallery();
    const columns = chat.querySelectorAll(".artifact-column");
    expect(columns.length).toBe(2);
    expect(chat.querySelectorAll("img.artifact-preview").length).toBe(2);
    // Clicking a preview is the way into the Canvas panel (the existing
    // surface), and the button carries everything the push needs to name the
    // artifact — no hidden state lookup.
    const open = chat.querySelector(
      '.artifact-open[data-action="open-artifact-canvas"][data-run="run-1"][data-task-run="cell-1"][data-path="pagoda.vox.json"]',
    );
    expect(open).not.toBeNull();
    expect(open.querySelector("img.artifact-preview")).not.toBeNull();
    expect(chat.querySelector(".artifact-column figcaption").textContent).toContain(
      "qwen2.5-coder",
    );
    // Same task for every column is the whole point — and the previews are
    // the captured artifact rendered by the harness, never a screenshot.
    expect(chat.textContent).toContain("Same task, every model");
  });

  it("shows the model's answer for a cell that built no artifact", () => {
    // The text-reasoning majority of a suite produces no file: without the
    // cell's answer the side-by-side was a grid of empty placeholders.
    state.artifactGallery = {
      benchmarkId: "oxmark-14",
      taskId: "chain_of_custody",
      columns: [
        column({
          previewSrc: null,
          previewPath: null,
          output: "VERDICT: PROVEN, UNPROVEN, DISPROVEN, DISPROVEN",
          artifacts: { captured: false, artifacts: [] },
        }),
      ],
    };
    renderArtifactGallery();
    const answer = chat.querySelector(".artifact-answer");
    expect(answer).not.toBeNull();
    expect(answer.textContent).toContain("VERDICT: PROVEN, UNPROVEN, DISPROVEN, DISPROVEN");
  });

  it("shows why a cell failed beside its verdict", () => {
    state.artifactGallery = {
      benchmarkId: "oxmark-14",
      taskId: "chain_of_custody",
      columns: [
        column({
          previewSrc: null,
          output: "",
          cell: { passed: false, failure_reason: "expected output not found in response" },
          artifacts: { captured: false, artifacts: [], passed: false },
        }),
      ],
    };
    renderArtifactGallery();
    const reason = chat.querySelector(".artifact-reason");
    expect(reason).not.toBeNull();
    expect(reason.textContent).toContain("expected output not found in response");
  });

  it("reads the verdict from the cell, not from what it captured", () => {
    // A text-only cell captures nothing, so an artifact-derived verdict read
    // "not captured" for every model — the pass/fail the comparison exists to
    // show was invisible exactly where it mattered.
    state.artifactGallery = {
      benchmarkId: "oxmark-14",
      taskId: "chain_of_custody",
      columns: [
        column({ previewSrc: null, cell: { passed: true }, artifacts: { captured: false, artifacts: [] } }),
        column({ runId: "run-2", taskRunId: "cell-2", previewSrc: null, cell: { passed: false }, artifacts: { captured: false, artifacts: [] } }),
      ],
    };
    renderArtifactGallery();
    const verdicts = [...chat.querySelectorAll(".artifact-verdict")].map((el) => el.textContent);
    expect(verdicts).toEqual(["passed", "failed"]);
    expect(verdicts).not.toContain("not captured");
  });

  it("says when a cell recorded no answer at all", () => {
    state.artifactGallery = {
      benchmarkId: "oxmark-14",
      taskId: "chain_of_custody",
      columns: [column({ previewSrc: null, output: "", artifacts: { captured: false, artifacts: [] } })],
    };
    renderArtifactGallery();
    expect(chat.textContent).toContain("No answer was recorded");
  });

  it("says a run never captured instead of showing a blank", () => {
    state.artifactGallery = {
      benchmarkId: "visual-voxel",
      taskId: "pagoda_five_tier",
      columns: [
        column({
          previewSrc: null,
          artifacts: { captured: false, artifacts: [] },
        }),
      ],
    };
    renderArtifactGallery();
    expect(chat.textContent).toContain("No artifact captured for this cell");
    expect(chat.querySelector("img.artifact-preview")).toBeNull();
  });

  it("puts the verdict buttons on a pending column", () => {
    state.artifactGallery = {
      benchmarkId: "visual-voxel",
      taskId: "pagoda_five_tier",
      columns: [
        column({
          artifacts: { captured: true, artifacts: [{ path: "pagoda.vox.json" }], reviewState: "pending" },
        }),
      ],
    };
    renderArtifactGallery();
    expect(chat.textContent).toContain("awaiting review");
    const pass = chat.querySelector(
      '[data-action="review-benchmark-task"][data-run="run-1"][data-task-run="cell-1"][data-verdict="pass"]',
    );
    expect(pass).not.toBeNull();
    expect(chat.querySelector('[data-verdict="fail"]')).not.toBeNull();
  });

  it("reports a column that failed to load", () => {
    state.artifactGallery = {
      benchmarkId: "visual-voxel",
      taskId: "pagoda_five_tier",
      columns: [column({ previewSrc: null, artifacts: null, error: "boom" })],
    };
    renderArtifactGallery();
    expect(chat.textContent).toContain("Could not load artifacts");
  });

  it("counts the columns that rendered a preview in the header", () => {
    state.artifactGallery = {
      benchmarkId: "visual-voxel",
      taskId: "pagoda_five_tier",
      // Two DISTINCT runs (made the header count runs honestly, so
      // two columns sharing one runId would read "across 1 run").
      columns: [column(), column({ runId: "run-2", previewSrc: null, artifacts: { captured: false } })],
    };
    renderArtifactGallery();
    expect(chat.textContent).toContain("2 runs");
    expect(chat.textContent).toContain("1 with an artifact");
  });

  it("counts the columns that carry an answer in the header", () => {
    state.artifactGallery = {
      benchmarkId: "oxmark-14",
      taskId: "chain_of_custody",
      columns: [
        column({ previewSrc: null, output: "ANSWER A" }),
        column({ runId: "run-2", taskRunId: "cell-2", previewSrc: null, output: "ANSWER B" }),
      ],
    };
    renderArtifactGallery();
    expect(chat.textContent).toContain("2 with an answer");
  });

  it("names the run and keeps the model beside it", () => {
    // The column head carries the run's name (the operator's label) with the
    // model it measured under it — the gallery's axis is the model, so it
    // stays visible, and the two runs of one model are told apart.
    state.artifactGallery = {
      benchmarkId: "oxmark-14",
      taskId: "chain_of_custody",
      columns: [
        column({ label: "baseline", model: "probe-model", tooltip: "baseline · probe-model · oxmark-14" }),
        column({ runId: "run-2", taskRunId: "cell-2", label: "after-fix", model: "probe-model", tooltip: "after-fix · probe-model · oxmark-14" }),
      ],
    };
    renderArtifactGallery();
    const heads = [...chat.querySelectorAll(".artifact-column-name")].map((el) => el.textContent);
    expect(heads[0]).toContain("baseline");
    expect(heads[0]).toContain("probe-model");
    expect(heads[1]).toContain("after-fix");
    // The hover names the whole identity.
    expect(chat.querySelector(".artifact-column-name strong").getAttribute("title")).toBe(
      "baseline · probe-model · oxmark-14",
    );
  });

  it("does not repeat the model when it IS the name", () => {
    // An unlabelled run is named by its model — showing it twice would be
    // noise, so the second line stays off.
    state.artifactGallery = {
      benchmarkId: "oxmark-14",
      taskId: "chain_of_custody",
      columns: [column({ label: "probe-model", model: "probe-model" })],
    };
    renderArtifactGallery();
    expect(chat.querySelector(".artifact-column-name small")).toBeNull();
  });

  it("renders one column per model cell for a multi-lane run", () => {
    // The operator's case: ONE run carrying three model lanes. Each lane is a
    // column of its own, named by the model with the run's label beside it —
    // and the header counts columns and runs honestly.
    const runLabel = "deepseek-flash, glm-5.3, glm-5.3-flash";
    state.artifactGallery = {
      benchmarkId: "jade-pagoda-garden-long",
      taskId: "sunlit_voxel_garden",
      columns: [
        column({ runId: "run-multi", taskRunId: "cell-deepseek", label: "deepseek-flash", model: runLabel }),
        column({ runId: "run-multi", taskRunId: "cell-glm53", label: "glm-5.3", model: runLabel }),
        column({ runId: "run-multi", taskRunId: "cell-glm53f", label: "glm-5.3-flash", model: runLabel }),
      ],
    };
    renderArtifactGallery();
    const heads = [...chat.querySelectorAll(".artifact-column-name strong")].map((el) => el.textContent);
    expect(heads).toEqual(["deepseek-flash", "glm-5.3", "glm-5.3-flash"]);
    const companions = [...chat.querySelectorAll(".artifact-column-name small")].map((el) => el.textContent);
    expect(companions).toEqual([runLabel, runLabel, runLabel]);
    expect(chat.textContent).toContain("3 columns · 1 run");
    expect(chat.textContent).toContain("One column per model cell");
  });

  it("names the scope it is showing and offers the other one", () => {
    // The run scope is the default a scorecard's Compare button asks for, and
    // the chip row states what each scope covers — the count is the promise the
    // switch keeps, so a silent filter is never possible.
    state.artifactGallery = {
      benchmarkId: "jade-pagoda-garden",
      taskId: "sunlit_voxel_garden",
      scope: "run",
      runId: "run-a",
      runLabel: "LFM2.5, Qwen3.6, Ternary",
      runTotalColumns: 3,
      allTotalColumns: 27,
      totalColumns: 3,
      columns: [column(), column({ taskRunId: "cell-2", label: "qwen3.6" })],
    };
    renderArtifactGallery();
    expect(chat.querySelector(".chat-title").textContent).toContain("This run");
    expect(chat.querySelector(".chat-title").textContent).toContain("LFM2.5, Qwen3.6, Ternary");
    const chips = [...chat.querySelectorAll(".gallery-scope button")];
    expect(chips.map((chip) => [chip.dataset.scope, chip.getAttribute("aria-pressed"), chip.textContent])).toEqual([
      ["run", "true", "This run · 3"],
      ["all", "false", "All runs · 27"],
    ]);
  });

  it("falls back to the all-runs chips when a hand-seeded gallery has no counts", () => {
    // A gallery seeded without scope metadata (older state, a test fixture) must
    // still render: no scope is claimed, and neither chip shows a fake count.
    state.artifactGallery = {
      benchmarkId: "oxmark-14",
      taskId: "chain_of_custody",
      columns: [column()],
    };
    renderArtifactGallery();
    const chips = [...chat.querySelectorAll(".gallery-scope button")];
    expect(chips.map((chip) => chip.textContent)).toEqual(["This run", "All runs"]);
    expect(chips[0].disabled).toBe(true);
  });

  it("says what the cap cut when the comparison was truncated", () => {
    state.artifactGallery = {
      benchmarkId: "jade-pagoda-garden-long",
      taskId: "sunlit_voxel_garden",
      totalColumns: 8,
      columns: [column(), column({ runId: "run-2", taskRunId: "cell-2", label: "glm-4.6" })],
    };
    renderArtifactGallery();
    expect(chat.textContent).toContain("2 of 8");
  });
});
