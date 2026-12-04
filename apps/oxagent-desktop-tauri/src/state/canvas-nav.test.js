// The Canvas address bar's back/forward: the per-tab URL history folds in
// from every observed snapshot row (operator navigate, agent show_url push),
// back/forward walk it through the same push route as a fresh navigate, and
// pruning a closed tab drops its history with it.

import { describe, it, expect, beforeEach, vi } from "vitest";

vi.mock("../api.js", () => ({
  gateway: vi.fn(),
  mutate: vi.fn(),
  getCanvas: vi.fn(async () => ({ tabs: [], tab_count: 0 })),
  pushCanvasTab: vi.fn(async () => ({ tab: {} })),
  closeCanvasTab: vi.fn(async () => true),
  canvasArtifact: vi.fn(async () => ({ data_base64: "", mime: "image/png", size: 0 })),
  getCanvasRawText: vi.fn(async () => ""),
  // The canvas content module loads HTML artifacts from this URL; the module
  // graph pulls it in even where the navigation tests never build one.
  canvasArtifactDocumentUrl: vi.fn(() => "http://127.0.0.1:18789/api/v1/canvas/artifacts/s1/t1/tok"),
  stopCommandCenterPoll: vi.fn(),
}));
import { getCanvas, pushCanvasTab } from "../api.js";

import { state } from "../test/_harness.js";
import {
  loadCanvasTabs,
  canvasNavState,
  canvasNavBack,
  canvasNavForward,
  pruneCanvasContent,
} from "./canvas.js";

function browserTab(url) {
  return {
    id: "t1",
    session_id: "s1",
    kind: "browser",
    title: "Dev server",
    url,
    source: "operator",
    created_at: "2026-09-02T10:00:00Z",
    updated_at: "2026-09-02T10:00:00Z",
  };
}

// Both history URLs pre-registered live: the navigate path then skips the
// waiting-probe timers entirely (a dead fetch probe would reschedule across
// tests).
beforeEach(() => {
  vi.clearAllMocks();
  state.selectedSessionId = "s1";
  state.canvas.sessionId = "s1";
  state.canvas.tabs = [];
  state.canvas.activeTabId = null;
  state.canvas.waiting = null;
  state.canvas.liveUrls = new Set(["http://127.0.0.1:9001/", "http://127.0.0.1:9002/"]);
  // The nav history is module-level (it must outlive any single snapshot);
  // dropping every entry keeps the tests independent.
  pruneCanvasContent([]);
});

async function showTab(url) {
  getCanvas.mockResolvedValue({ tabs: [browserTab(url)], tab_count: 1 });
  await loadCanvasTabs();
}

describe("canvas navigation history", () => {
  it("builds from the observed snapshots and walks back/forward", async () => {
    await showTab("http://127.0.0.1:9001/");
    expect(canvasNavState("t1")).toEqual({ canBack: false, canForward: false });

    // The agent (or the operator's URL bar) moves the tab; the next snapshot
    // folds the new URL in as a forward entry.
    await showTab("http://127.0.0.1:9002/");
    expect(canvasNavState("t1")).toEqual({ canBack: true, canForward: false });

    await canvasNavBack("t1");
    expect(pushCanvasTab).toHaveBeenCalledWith(
      "s1",
      expect.objectContaining({ action: "show_url", url: "http://127.0.0.1:9001/", tab_id: "t1" }),
    );
    // The snapshot after the back lands on the URL the history already
    // carries — the dedupe keeps it as a step, not a fork.
    await showTab("http://127.0.0.1:9001/");
    expect(canvasNavState("t1")).toEqual({ canBack: false, canForward: true });

    await canvasNavForward("t1");
    expect(pushCanvasTab).toHaveBeenLastCalledWith(
      "s1",
      expect.objectContaining({ action: "show_url", url: "http://127.0.0.1:9002/", tab_id: "t1" }),
    );
    expect(canvasNavState("t1")).toEqual({ canBack: true, canForward: false });
  });

  it("a navigate past the edges is a no-op, not a wrap", async () => {
    await showTab("http://127.0.0.1:9001/");
    expect(await canvasNavBack("t1")).toBeNull();
    expect(await canvasNavForward("t1")).toBeNull();
    expect(pushCanvasTab).not.toHaveBeenCalled();
  });

  it("history dies with the tab (prune keeps nothing stale)", async () => {
    await showTab("http://127.0.0.1:9001/");
    await showTab("http://127.0.0.1:9002/");
    expect(canvasNavState("t1").canBack).toBe(true);
    pruneCanvasContent(["other"]);
    expect(canvasNavState("t1")).toEqual({ canBack: false, canForward: false });
  });
});
