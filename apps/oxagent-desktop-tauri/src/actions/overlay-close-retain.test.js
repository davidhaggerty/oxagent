// Overlay close-retain (memory loop): an operator-open overlay releases
// the payload its last open fetched. The Command Center drops the cross-session
// snapshot through the generic float-window close hook (window ×, outside-click
// dismissal, Escape, rail toggle); the side panel drops the Explorer/Review
// payloads on panel and tab closes; the pair sheet resets its module state on
// the dialog's close event.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock } from "../test/_harness.js";
import "../actions.js";
import { clicks } from "./project.js";
import { closeFloatWindowSurface } from "./float-windows.js";

let revokedMediaUrls = [];

function floatSlot(id) {
  return { open: true, pinned: false, minimized: false, x: null, y: null, w: 420, h: 480, z: 1 };
}

beforeEach(() => {
  localStorage.clear();
  invokeMock.mockReset();
  invokeMock.mockResolvedValue({ status: 200, body: "{}" });
});

describe("Command Center close releases the snapshot", () => {
  it("drops the fetched rows and view data but keeps paging preferences", () => {
    state.commandCenter = {
      runs: [{ run_id: "run-1", session_id: "s1", status: "running" }],
      attention: [{ session_id: "s-low" }],
      recentlyEnded: [{ run_id: "run-0", status: "completed" }],
      viewers: { s1: [{ viewer: "phone" }] },
      loading: false,
      error: null,
      lastRefresh: "2026-10-14T00:00:00.000Z",
      // Operator choices, not fetched data: close leaves them alone.
      endedFilter: "bench",
      endedLimit: 200,
      sections: { ended: false },
      stalledAfterMinutes: 45,
    };
    state.floatWindows.command = floatSlot("command");

    closeFloatWindowSurface("command");

    expect(state.commandCenter.runs).toEqual([]);
    expect(state.commandCenter.attention).toEqual([]);
    expect(state.commandCenter.recentlyEnded).toEqual([]);
    expect(state.commandCenter.viewers).toEqual({});
    expect(state.commandCenter.lastRefresh).toBeNull();
    expect(state.commandCenter.endedFilter).toBe("bench");
    expect(state.commandCenter.endedLimit).toBe(200);
    // The section folds are the operator's too, and the stall age is config
    // re-echoed by every snapshot — neither is fetched board state.
    expect(state.commandCenter.sections).toEqual({ ended: false });
    expect(state.commandCenter.stalledAfterMinutes).toBe(45);
    expect(state.floatWindows.command.open).toBe(false);
  });
});

describe("side-panel close releases fetched payloads", () => {
  beforeEach(() => {
    revokedMediaUrls = [];
    globalThis.URL.revokeObjectURL = (url) => revokedMediaUrls.push(url);
    state.selectedFilePath = "src/main.rs";
    state.projectTree = { path: ".", entries: [] };
    state.projectTreeChildren = { src: [{ name: "main.rs", path: "src/main.rs" }] };
    state.projectTreeLoading = false;
    state.projectTreeError = null;
    state.projectFileCache = { "src/main.rs": { path: "src/main.rs", content: "fn main() {}" } };
    state.projectFileLoading = false;
    state.projectFileError = null;
    state.projectMediaCache = {
      "img/a.png": { mime: "image/png", dataUrl: "data:image/png;base64,AA==" },
      "audio/a.wav": { mime: "audio/wav", objectUrl: "blob:a" },
    };
    state.projectDiffCache = { __full__: { files: [] }, "src/main.rs": { files: [] } };
    state.projectDiffLoading = false;
    state.projectDiffError = null;
    state.projectDiffNotice = null;
    state.artifactReview = { childIndex: 1, swarmRunId: "run-1", artifact: {}, diff: [] };
    state.reviewCallDiff = { callId: "call-1", path: "src/main.rs", entries: [] };
    state.inspectorKind = "file";
  });

  it("releases the Explorer and Review payloads on a whole-panel close", () => {
    state.sidePanel = { open: true, tabs: [{ id: "explorer", type: "explorer" }, { id: "review", type: "review" }], activeTabId: "review", floating: false };

    clicks["close-side-panel"]();

    expect(state.sidePanel.open).toBe(false);
    expect(state.sidePanel.tabs).toEqual([]);
    expect(state.selectedFilePath).toBeNull();
    expect(state.projectTree).toBeNull();
    expect(state.projectTreeChildren).toEqual({});
    expect(state.projectFileCache).toEqual({});
    expect(state.projectMediaCache).toEqual({});
    expect(state.projectDiffCache).toEqual({});
    expect(state.artifactReview).toBeNull();
    expect(state.reviewCallDiff).toBeNull();
    expect(state.inspectorKind).toBeNull();
    // The dropped audio object URL is revoked, not left pinned for the
    // webview's lifetime; the image data URL has nothing to revoke.
    expect(revokedMediaUrls).toEqual(["blob:a"]);
  });

  it("closing one tab leaves another tab's shared scope and payload", () => {
    state.sidePanel = { open: true, tabs: [{ id: "explorer", type: "explorer" }, { id: "review", type: "review" }], activeTabId: "review", floating: false };

    clicks["close-panel-tab"]({ target: { dataset: { tabId: "review" } } });

    expect(state.sidePanel.tabs).toEqual([{ id: "explorer", type: "explorer" }]);
    expect(state.projectDiffCache).toEqual({});
    expect(state.artifactReview).toBeNull();
    expect(state.reviewCallDiff).toBeNull();
    // The Explorer is still open, so its tree and the file focus survive.
    expect(state.projectTree).not.toBeNull();
    expect(state.projectTreeChildren).not.toEqual({});
    expect(state.selectedFilePath).toBe("src/main.rs");
  });

  it("closing the last tab releases the shared file focus too", () => {
    state.sidePanel = { open: true, tabs: [{ id: "explorer", type: "explorer" }], activeTabId: "explorer", floating: false };

    clicks["close-panel-tab"]({ target: { dataset: { tabId: "explorer" } } });

    expect(state.sidePanel.open).toBe(false);
    expect(state.selectedFilePath).toBeNull();
    expect(state.projectTree).toBeNull();
    expect(state.projectFileCache).toEqual({});
    expect(state.projectMediaCache).toEqual({});
  });
});
