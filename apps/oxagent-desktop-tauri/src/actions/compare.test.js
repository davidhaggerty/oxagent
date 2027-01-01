// The benchmark compare stage: click compare on a run with N finished cells →
// N live artifact panels side by side, each riding its own ticket-gated
// document route, with a per-panel "larger" focus and Escape/Close teardown.
// The stage mounts outside the patch cycle (iframes must not re-mount), so
// these tests drive the imperative module directly.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { invokeMock, state } from "../test/_harness.js";
import { openRunCompareStage, closeCompareStage, clicks } from "./compare.js";

const RUN_DETAIL = {
  run: {
    run_id: "r1",
    benchmark_id: "jade",
    label: "Three models",
    task_runs: [
      { task_run_id: "t1", model: "GLM 5.3 Flash", status: "passed", score: 1.0,
        review_state: "pass", duration_ms: 48000 },
      { task_run_id: "t2", model: "GPT-6.1 Sol", status: "passed", score: 0.8,
        review_state: "pass", duration_ms: 12000 },
      { task_run_id: "t3", model: "DeepSeek Flash", status: "llm_error", score: 0,
        review_state: null, duration_ms: null },
    ],
  },
};

// api.js's gateway() expects the Tauri invoke to answer `{status, body}` and
// parses `body` itself — every routed reply rides this envelope.
const reply = (payload) => ({ status: 200, body: JSON.stringify(payload) });

beforeEach(() => {
  state.selectedSessionId = "s1";
  state.baseUrl = "";
  state.canvasEnabled = true;
  state.canvas = {
    tabs: [], activeTabId: null, loading: false, error: null,
    waiting: null, liveUrls: new Set(),
  };
  state.compareStage = null;
  document.getElementById("compareStage")?.remove();
  invokeMock.mockReset();
  // api.js's gateway() expects the Tauri invoke to answer `{status, text}` and
  // parses `text` itself — so every routed reply rides that envelope.
  invokeMock.mockImplementation(async (command, args = {}) => {
    if (command !== "gateway_request") return null;
    const { path, body } = args;
    if (path === "/api/v1/benchmark-runs/r1") return reply(RUN_DETAIL);
    if (path?.startsWith("/api/v1/benchmark-runs/r1/tasks/") && path.endsWith("/artifacts")) {
      const taskRunId = path.split("/tasks/")[1].split("/")[0];
      return taskRunId === "t3"
        ? reply({ captured: false, artifacts: [] })
        : reply({ captured: true, artifacts: [{ path: "pagoda.html", mime: "text/html", size: 10 }] });
    }
    if (path === "/api/v1/sessions/s1/canvas") {
      // The transport serializes the body before invoke, so the pushed
      // artifact ref arrives as JSON text.
      const sent = typeof body === "string" ? JSON.parse(body) : body;
      const token = sent?.benchmark_artifact?.task_run_id === "t1"
        ? { id: "tab-a", artifact_token: "tk-a" }
        : { id: "tab-b", artifact_token: "tk-b" };
      return reply({ tab: token });
    }
    return reply(null);
  });
});

afterEach(() => {
  closeCompareStage();
});

function stage() {
  return document.getElementById("compareStage");
}

function panels() {
  return [...(stage()?.querySelectorAll(".compare-panel") ?? [])];
}

describe("compare stage", () => {
  it("tiles one live panel per finished cell, skipping cells without artifacts", async () => {
    await openRunCompareStage("r1");
    const frames = panels().map((panel) => panel.querySelector("iframe"));
    expect(frames).toHaveLength(2);
    expect(frames[0]?.src).toContain("/api/v1/canvas/artifacts/s1/tab-a/tk-a");
    expect(frames[1]?.src).toContain("/api/v1/canvas/artifacts/s1/tab-b/tk-b");
    expect(stage()?.querySelector(".compare-panel-name")?.textContent).toBe("GLM 5.3 Flash");
    expect(state.compareStage?.panels).toHaveLength(2);
  });

  it("shows six separately ticketed canvases and transcripts for three models × two samples", async () => {
    const models = ["Alpha", "Beta", "Gamma"];
    const modelCells = models.map((model, lane) => ({
      task_run_id: `cell-${lane}`, model, status: "passed",
      scoring_details: { sample_executions: [0, 1].map((index) => ({
        index, artifact_id: `artifact-${lane}-${index}`,
        session_id: `benchmark-task:r1:${lane}:0:s${index}`, passed: true,
      })) },
    }));
    const pushed = [];
    invokeMock.mockImplementation(async (command, { path, body } = {}) => {
      if (command !== "gateway_request") return null;
      if (path === "/api/v1/benchmark-runs/r1") {
        return reply({ run: { ...RUN_DETAIL.run, metadata: { samples: 2 }, task_runs: modelCells } });
      }
      if (path?.includes("/tasks/artifact-") && path.endsWith("/artifacts")) {
        return reply({ captured: true, artifacts: [{ path: "scene.html", mime: "text/html" }] });
      }
      if (path === "/api/v1/sessions/s1/canvas") {
        const { task_run_id } = (typeof body === "string" ? JSON.parse(body) : body).benchmark_artifact;
        pushed.push(task_run_id);
        return reply({ tab: { id: task_run_id, artifact_token: `ticket-${task_run_id}` } });
      }
      return reply([]);
    });
    await openRunCompareStage("r1");
    expect(pushed).toEqual(["artifact-0-0", "artifact-0-1", "artifact-1-0", "artifact-1-1", "artifact-2-0", "artifact-2-1"]);
    expect(panels()).toHaveLength(6);
    expect(new Set(panels().map((panel) => panel.querySelector("iframe").src)).size).toBe(6);
    const sampleName = panels()[5].querySelector(".compare-panel-name");
    expect(sampleName.textContent).toBe("Gamma · Sample 2");
    expect(sampleName.title).toBe(sampleName.textContent);
    clicks["compare-sample-transcript"]({ target: panels()[5].querySelector('[data-action="compare-sample-transcript"]') });
    expect(state.benchTranscript).toMatchObject({ sessionId: "benchmark-task:r1:2:0:s1", samples: 2 });
    expect(state.selectedSessionId).toBe("s1");
  });

  it("labels each panel with the model, the verdict, and the clock", async () => {
    await openRunCompareStage("r1");
    const head = panels()[1].querySelector(".compare-panel-head").textContent;
    expect(head).toContain("GPT-6.1 Sol");
    expect(head).toContain("pass 0.80");
    expect(head).toContain("12 s");
  });

  it("⤢ opens one panel larger and toggles back", async () => {
    await openRunCompareStage("r1");
    const stageEl = stage();
    clicks["focus-compare-panel"]({ target: { dataset: { tabId: "tab-b" } } });
    expect(stageEl.dataset.focus).toBe("tab-b");
    expect(panels().filter((panel) => panel.classList.contains("compare-panel--focus")))
      .toHaveLength(1);
    clicks["focus-compare-panel"]({ target: { dataset: { tabId: "tab-b" } } });
    expect(stageEl.dataset.focus).toBeUndefined();
  });

  it("↗ Canvas hands the panel to the dock and closes the stage", async () => {
    await openRunCompareStage("r1");
    state.canvas.tabs = [{ id: "tab-a", artifact_token: "tk-a" }];
    clicks["open-compare-in-canvas"]({ target: { dataset: { tabId: "tab-a" } } });
    expect(state.canvas.activeTabId).toBe("tab-a");
    expect(state.compareStage).toBeNull();
  });

  it("Close tears the stage down and clears the state", async () => {
    await openRunCompareStage("r1");
    clicks["close-compare-stage"]();
    expect(stage()).toBeNull();
    expect(state.compareStage).toBeNull();
  });

  it("Escape closes the stage", async () => {
    await openRunCompareStage("r1");
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    expect(stage()).toBeNull();
  });

  it("a run with fewer than two rendered panels never opens the stage", async () => {
    invokeMock.mockImplementation(async (command, args = {}) => {
      if (command !== "gateway_request") return null;
      const { path } = args;
      if (path === "/api/v1/benchmark-runs/r1") {
        return reply({ run: { ...RUN_DETAIL.run, task_runs: [RUN_DETAIL.run.task_runs[2]] } });
      }
      return reply({ captured: false, artifacts: [] });
    });
    await openRunCompareStage("r1");
    expect(stage()).toBeNull();
  });
});

describe("compare stage entry", () => {
  it("the run-menu action routes the run id", async () => {
    const spy = vi.fn();
    const original = clicks["open-run-compare"];
    clicks["open-run-compare"] = spy;
    clicks["open-run-compare"]({ target: { dataset: { run: "r9" } } });
    clicks["open-run-compare"] = original;
    expect(spy).toHaveBeenCalledWith(expect.objectContaining({
      target: expect.objectContaining({ dataset: { run: "r9" } }),
    }));
  });
});
