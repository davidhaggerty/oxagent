// Tests for the swarm artifact review action (actions/project.js): opening
// the artifact inspector must close the swarm float window. The inspector
// renders docked, beneath the float host — with the float still open it
// covers the inspector and swallows the Apply/Discard clicks (observed live:
// the swarm-siblings / swarm-deny drills timed out clicking docked controls
// through ".float-window-body intercepts pointer events").

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock } from "../test/_harness.js";
import "../actions.js";
import { clicks } from "./project.js";

beforeEach(() => {
  localStorage.clear();
  invokeMock.mockReset();
  invokeMock.mockResolvedValue({ status: 200, body: "{}" });
  state.selectedSessionId = "s1";
  state.floatWindows.swarm = { open: true, pinned: false, x: null, y: null, w: 520, h: 560, z: 81 };
  state.attachments = [];
});

describe("review-artifact — swarm float teardown", () => {
  it("closes the swarm float window so the docked inspector is clickable", () => {
    clicks["review-artifact"]({ target: { dataset: { child: "1", run: "run-1" } } });
    expect(state.floatWindows.swarm.open).toBe(false);
    expect(state.sidePanel.open).toBe(true);
    expect(state.sidePanel.activeTabId).toBe("review");
    expect(state.artifactReview?.childIndex).toBe(1);
    expect(state.artifactReview?.loading).toBe(true);
  });

  it("leaves the float state clean when no float was open", () => {
    state.floatWindows.swarm = { open: false, pinned: false, x: null, y: null, w: 520, h: 560, z: 0 };
    clicks["review-artifact"]({ target: { dataset: { child: "1", run: "run-1" } } });
    expect(state.floatWindows.swarm.open).toBe(false);
    expect(state.sidePanel.open).toBe(true);
    expect(state.sidePanel.activeTabId).toBe("review");
  });
});

// The Review tab renders from the diff cache and nothing else loaded it: the
// tab opened onto "No diff loaded." until an explorer click happened to fetch
// first. Opening the tab is the fetch.
const diffCalls = () =>
  invokeMock.mock.calls
    .filter(([cmd]) => cmd === "gateway_request")
    .filter(([, opts]) => String(opts.path).includes("/project/diff"))
    .map(([, opts]) => opts.path);

describe("Review tab — opening it loads the diff", () => {
  beforeEach(() => {
    state.sidePanel = { open: false, tabs: [], activeTabId: null, floating: false };
    state.artifactReview = null;
    state.selectedFilePath = null;
    state.projectDiffCache = {};
    state.projectDiffLoading = false;
    state.projectDiffError = null;
  });

  it("fetches the whole working tree when the tab opens from the launcher", async () => {
    clicks["open-panel-tab"]({ target: { dataset: { panelType: "review" } } });
    expect(state.sidePanel.activeTabId).toBe("review");
    await vi.waitFor(() => expect(diffCalls().length).toBe(1));
    // Nothing is in focus, so the request carries no path filter.
    expect(diffCalls()[0]).not.toContain("?path=");
  });

  it("scopes that first fetch to the file already in focus", async () => {
    state.selectedFilePath = "src/main.rs";
    clicks["open-panel-tab"]({ target: { dataset: { panelType: "review" } } });
    await vi.waitFor(() => expect(diffCalls().length).toBe(1));
    expect(diffCalls()[0]).toContain(`?path=${encodeURIComponent("src/main.rs")}`);
  });

  it("re-reads the diff when the operator switches back to the tab", async () => {
    // A panel left open across a run shows the tree as it was before it.
    state.sidePanel = { open: true, tabs: [{ id: "review", type: "review" }], activeTabId: "review", floating: false };
    state.projectDiffCache = { __full__: { files: [] } };
    clicks["activate-panel-tab"]({ target: { dataset: { tabId: "review" } } });
    await vi.waitFor(() => expect(diffCalls().length).toBe(1));
  });

  it("leaves a swarm artifact review alone when a tab is activated", async () => {
    state.sidePanel = { open: true, tabs: [{ id: "review", type: "review" }], activeTabId: "activity", floating: false };
    state.artifactReview = { childIndex: 1, swarmRunId: "run-1", loading: false, error: null, artifact: {} };
    clicks["activate-panel-tab"]({ target: { dataset: { tabId: "review" } } });
    expect(diffCalls()).toEqual([]);
    expect(state.artifactReview?.childIndex).toBe(1);
  });

  it("returns a swarm artifact review's tab to the working-tree diff", async () => {
    state.artifactReview = { childIndex: 1, swarmRunId: "run-1", loading: false, error: null, artifact: {} };
    clicks["close-artifact-review"]();
    expect(state.artifactReview).toBeNull();
    await vi.waitFor(() => expect(diffCalls().length).toBe(1));
  });
});

describe("transcript file links", () => {
  beforeEach(() => {
    state.sidePanel = { open: false, tabs: [], activeTabId: null, floating: false };
    state.selectedFilePath = null;
    state.projectDiffCache = {};
    state.projectFileCache = {};
    state.artifactReview = null;
    state.reviewCallDiff = null;
    state.history = [];
    state.sessions = [{ session_id: "s1", project_root: "/tmp/chip-ws" }];
  });

  it("opens a read's absolute path as the workspace-relative file", async () => {
    // The live report: the chip carried the tool call's own path, which was
    // absolute (`/…/crates/gateway/src/http/tests.rs`), and the panel answered
    // "Path not found in workspace" about a file the workspace held. The panel
    // names a file the way its tree does, so the selection and the request are
    // the workspace-relative spelling.
    clicks["open-workspace-path"]({
      target: { dataset: { path: "/tmp/chip-ws/crates/gateway/src/http/tests.rs", mode: "file" } },
    });
    expect(state.selectedFilePath).toBe("crates/gateway/src/http/tests.rs");
    expect(state.sidePanel.activeTabId).toBe("explorer");
    await vi.waitFor(() =>
      expect(
        invokeMock.mock.calls.some(([cmd, opts]) =>
          cmd === "gateway_request"
          && String(opts.path).includes(`/project/file?path=${encodeURIComponent("crates/gateway/src/http/tests.rs")}`)
        )
      ).toBe(true)
    );
  });

  it("leaves an absolute path outside the workspace as given", async () => {
    clicks["open-workspace-path"]({
      target: { dataset: { path: "/elsewhere/notes.txt", mode: "file" } },
    });
    expect(state.selectedFilePath).toBe("/elsewhere/notes.txt");
  });

  it("opens a written file's diff in the Review tab", async () => {
    const event = { preventDefault: vi.fn() };
    clicks["open-workspace-path"]({ event, target: { dataset: { path: "src/a.rs", mode: "diff" } } });
    // The chip lives inside a tool cell's <summary>: asking for the diff must
    // not also fold the row it came from.
    expect(event.preventDefault).toHaveBeenCalled();
    expect(state.selectedFilePath).toBe("src/a.rs");
    expect(state.sidePanel.activeTabId).toBe("review");
    await vi.waitFor(() => expect(diffCalls().length).toBe(1));
    expect(diffCalls()[0]).toContain(`?path=${encodeURIComponent("src/a.rs")}`);
  });

  it("answers a patch chip's click from the call's own persisted diff", async () => {
    state.history = [
      { role: "assistant", content: "", tool_calls: [{ id: "call-1", name: "edit", arguments: { path: "src/a.rs" } }] },
      { role: "tool", tool_call_id: "call-1", tool_results: [{ data: { file_diffs: [{ path: "src/a.rs", diff: "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1 +1 @@\n-old\n+new\n", truncated: false }] } }] },
    ];
    const event = { preventDefault: vi.fn() };
    clicks["open-workspace-path"]({ event, target: { dataset: { path: "src/a.rs", mode: "diff", callId: "call-1" } } });
    expect(state.selectedFilePath).toBe("src/a.rs");
    expect(state.sidePanel.activeTabId).toBe("review");
    // The panel paints the call's recorded diff — no tree fetch behind it.
    // The tree cannot answer once the run committed, staged, or reverted.
    expect(state.reviewCallDiff).toEqual({
      callId: "call-1",
      path: "src/a.rs",
      entries: [expect.objectContaining({ path: "src/a.rs" })],
    });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(diffCalls()).toEqual([]);
  });

  it("falls back to the working tree when the call has no persisted diff", async () => {
    // A chip naming an unknown (or pre-file_diffs) call is the legacy path.
    clicks["open-workspace-path"]({ target: { dataset: { path: "src/a.rs", mode: "diff", callId: "call-9" } } });
    expect(state.reviewCallDiff).toBeNull();
    await vi.waitFor(() => expect(diffCalls().length).toBe(1));
    expect(diffCalls()[0]).toContain(`?path=${encodeURIComponent("src/a.rs")}`);
  });

  // A live row is the one chip the transcript cannot answer for itself: the
  // run persists each tool result as the call lands, but the client reloads
  // history at run boundaries, so mid-run `state.history` is the pre-run
  // window — no result row, no `file_diffs` — and the working tree cannot see
  // a run working in a linked worktree (`.oxagent/worktrees/<name>/…`,
  // gitignored), a gitignored root, or a change already committed. The click
  // answers from the gateway's persisted row rather than "No changes to
  // <path>" under a row that reports the write.
  const liveDiff = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1 +1 @@\n-old\n+new\n";
  const persistedPage = {
    history: [
      { id: 1, role: "user", content: "go" },
      { id: 2, role: "assistant", content: "", tool_calls: [{ id: "call-live", name: "write", arguments: { path: "src/a.rs" } }] },
      { id: 3, role: "tool", tool_call_id: "call-live", tool_results: [{ data: { file_diffs: [{ path: "src/a.rs", diff: liveDiff, truncated: false }] } }] },
    ],
    message_count: 3,
    history_total: 3,
    history_offset: 0,
  };
  const historyCalls = () =>
    invokeMock.mock.calls
      .filter(([cmd]) => cmd === "gateway_request")
      .filter(([, opts]) => String(opts.path).includes("/history"));

  it("answers a live call's chip from the row the gateway already persisted", async () => {
    state.history = [{ id: 1, role: "user", content: "go" }];
    state.streaming = { sessionId: "s1", status: "running", toolTimeline: [{ toolCallId: "call-live", name: "write", done: true }] };
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "gateway_request" && String(opts?.path || "").includes("/history")) {
        return Promise.resolve({ status: 200, body: JSON.stringify(persistedPage) });
      }
      return Promise.resolve({ status: 200, body: "{}" });
    });
    clicks["open-workspace-path"]({
      target: { dataset: { path: "src/a.rs", mode: "diff", callId: "call-live" } },
    });
    await vi.waitFor(() => expect(state.reviewCallDiff?.callId).toBe("call-live"));
    expect(historyCalls().length).toBe(1);
    expect(state.reviewCallDiff?.entries).toEqual([expect.objectContaining({ path: "src/a.rs" })]);
    // The tail page lands in the transcript, so the Review tab's changed-file
    // index counts the same row.
    expect(state.history.map((row) => row.id)).toEqual([1, 2, 3]);
    // The tree is never asked: it has nothing to say about this change.
    expect(diffCalls()).toEqual([]);
  });

  it("still falls back to the tree when that re-read answers nothing", async () => {
    state.history = [{ id: 1, role: "user", content: "go" }];
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "gateway_request" && String(opts?.path || "").includes("/history")) {
        return Promise.resolve({ status: 500, body: JSON.stringify({ error: "gateway down" }) });
      }
      return Promise.resolve({ status: 200, body: "{}" });
    });
    clicks["open-workspace-path"]({
      target: { dataset: { path: "src/a.rs", mode: "diff", callId: "call-live" } },
    });
    await vi.waitFor(() => expect(diffCalls().length).toBe(1));
    expect(state.reviewCallDiff).toBeNull();
    expect(state.history.map((row) => row.id)).toEqual([1]);
  });

  it("answers from the newest call wearing a reused id", async () => {
    // Provider ids are not unique across a session — some restart them every
    // turn — and the chip that was clicked is the newest row carrying it.
    state.history = [
      { role: "tool", tool_call_id: "call_0", tool_results: [{ data: { file_diffs: [{ path: "old.rs", diff: "--- a/old.rs\n+++ b/old.rs\n@@ -1 +1 @@\n-a\n+b\n" }] } }] },
      { role: "tool", tool_call_id: "call_0", tool_results: [{ data: { file_diffs: [{ path: "src/a.rs", diff: "--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1 +1 @@\n-old\n+new\n" }] } }] },
    ];
    clicks["open-workspace-path"]({ target: { dataset: { path: "src/a.rs", mode: "diff", callId: "call_0" } } });
    expect(state.reviewCallDiff?.entries?.[0]?.path).toBe("src/a.rs");
  });

  it("leaves call mode on an explicit scope choice", async () => {
    state.reviewCallDiff = { callId: "call-1", path: "src/a.rs", entries: [{ path: "src/a.rs", diff: "+" }] };
    clicks["review-diff-scope"]({ target: { dataset: { path: "" } } });
    expect(state.reviewCallDiff).toBeNull();
    await vi.waitFor(() => expect(diffCalls().length).toBe(1));
  });

  it("returns to the working tree from the call view", () => {
    state.selectedFilePath = "src/a.rs";
    state.reviewCallDiff = { callId: "call-1", path: "src/a.rs", entries: [{ path: "src/a.rs", diff: "+" }] };
    clicks["review-working-tree"]();
    expect(state.reviewCallDiff).toBeNull();
    // The exit keeps the file in focus — it changes the basis, not the scope.
    expect(state.selectedFilePath).toBe("src/a.rs");
  });

  it("steps a swarm artifact review aside so the diff is actually visible", async () => {
    state.artifactReview = { childIndex: 1, swarmRunId: "run-1", loading: false, error: null, artifact: {} };
    clicks["open-workspace-path"]({ target: { dataset: { path: "src/a.rs", mode: "diff" } } });
    expect(state.artifactReview).toBeNull();
    await vi.waitFor(() => expect(diffCalls().length).toBe(1));
  });

  it("opens the file itself for a read target", async () => {
    clicks["open-workspace-path"]({ target: { dataset: { path: "src/a.rs", mode: "file" } } });
    expect(state.sidePanel.activeTabId).toBe("explorer");
    expect(state.selectedFilePath).toBe("src/a.rs");
    const paths = invokeMock.mock.calls
      .filter(([cmd]) => cmd === "gateway_request")
      .map(([, opts]) => String(opts.path));
    await vi.waitFor(() => expect(paths.some((p) => p.includes("/project/file"))).toBe(true));
    expect(paths.some((p) => p.includes("/project/diff"))).toBe(false);
  });

  it("ignores a chip with no path", () => {
    clicks["open-workspace-path"]({ target: { dataset: {} } });
    expect(state.sidePanel.activeTabId).toBeNull();
    expect(diffCalls()).toEqual([]);
  });
});

describe("Review scope control", () => {
  beforeEach(() => {
    state.selectedFilePath = "src/a.rs";
    state.projectDiffCache = {};
  });

  it("clears the file in focus for 'all changes'", async () => {
    clicks["review-diff-scope"]({ target: { dataset: { path: "" } } });
    expect(state.selectedFilePath).toBeNull();
    await vi.waitFor(() => expect(diffCalls().length).toBe(1));
    expect(diffCalls()[0]).not.toContain("?path=");
  });

  it("re-reads the current scope on refresh", async () => {
    state.projectDiffError = "boom";
    clicks["refresh-project-diff"]();
    expect(state.projectDiffError).toBeNull();
    await vi.waitFor(() => expect(diffCalls().length).toBe(1));
    expect(diffCalls()[0]).toContain(`?path=${encodeURIComponent("src/a.rs")}`);
  });
});
