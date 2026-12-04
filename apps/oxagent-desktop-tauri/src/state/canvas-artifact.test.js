// Opening a benchmark artifact in the Canvas panel — the operator path. It names
// the run/cell/artifact and lets the gateway read the bytes through the artifact
// store, so the assertion that matters is the push body: it must carry the
// reference (never a raw filesystem path) and then open the panel on the tab the
// gateway created.

import { describe, it, expect, beforeEach, vi } from "vitest";

const pushCanvasTab = vi.fn(async () => ({ tab: { id: "tab-1", kind: "html" } }));
const openCanvas = vi.fn();
const showToast = vi.fn();

vi.mock("../api.js", () => ({ pushCanvasTab: (...args) => pushCanvasTab(...args) }));
vi.mock("../render/_internal.js", () => ({ showToast: (...args) => showToast(...args) }));
vi.mock("./render-scheduling.js", () => ({ requestRender: () => {} }));
vi.mock("./panels.js", () => ({
  openSidePanelTab: (...args) => openCanvas(...args),
  closeSidePanelTab: () => {},
  sidePanelTabByType: () => null,
  floatSidePanel: () => {},
  unsetSidePanelFloat: () => {},
}));

const { state } = await import("./core.js");
const { openBenchmarkArtifactInCanvas } = await import("./canvas.js");

describe("openBenchmarkArtifactInCanvas", () => {
  beforeEach(() => {
    pushCanvasTab.mockClear();
    openCanvas.mockClear();
    showToast.mockClear();
    state.selectedSessionId = "session-1";
    state.canvasEnabled = true;
  });

  it("pushes the artifact reference and opens the panel on the new tab", async () => {
    const tabId = await openBenchmarkArtifactInCanvas({
      runId: "run-1",
      taskRunId: "cell-1",
      path: "pagoda.vox.json",
    });
    expect(pushCanvasTab).toHaveBeenCalledWith("session-1", {
      action: "show_benchmark_artifact",
      benchmark_artifact: {
        run_id: "run-1",
        task_run_id: "cell-1",
        path: "pagoda.vox.json",
      },
    });
    expect(tabId).toBe("tab-1");
    // openCanvas() opens the dock and activates the tab it was given — the tab id
    // is the observable effect (the dock itself is mocked away here).
    expect(state.canvas.activeTabId).toBe("tab-1");
    // The document URL needs the artifact path: the page is fetched at
    // `<token>/<path>` so its own relative imports resolve beside it.
    expect(state.canvasArtifactPaths["tab-1"]).toBe("pagoda.vox.json");
  });

  it("refuses without a thread or with the panel switched off, and says why", async () => {
    state.selectedSessionId = null;
    expect(await openBenchmarkArtifactInCanvas({ runId: "r", taskRunId: "c", path: "p" })).toBeNull();
    expect(pushCanvasTab).not.toHaveBeenCalled();

    state.selectedSessionId = "session-1";
    state.canvasEnabled = false;
    expect(await openBenchmarkArtifactInCanvas({ runId: "r", taskRunId: "c", path: "p" })).toBeNull();
    expect(pushCanvasTab).not.toHaveBeenCalled();
    expect(showToast).toHaveBeenCalled();
  });

  it("ignores an incomplete reference", async () => {
    expect(await openBenchmarkArtifactInCanvas({ runId: "r" })).toBeNull();
    expect(pushCanvasTab).not.toHaveBeenCalled();
  });
});
