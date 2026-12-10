// The dock's Explorer reads ONE session at a time (state/panel-session.js): the
// benchmark cell whose transcript is on screen, else the selected thread.
//
// The failure these pin: the Bench pane's cell drill-in deliberately leaves
// `state.selectedSessionId` on the chat thread, so every explorer read used to
// resolve the cell's workspace-relative paths against the THREAD's repo — the
// tree showed the repo beside a cell transcript, and the viewer answered
// "Path not found in workspace: .oxagent/render/_diag26.png" about a
// screenshot the cell had just written into its own fixture copy. The scope
// also has to drop the previous workspace's caches: they are keyed by
// workspace-RELATIVE path, which means nothing outside the workspace it came
// from.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { invokeMock, state } from "./_harness.js";
import { closeSidePanel, openSidePanelTab } from "../state.js";
import { loadProjectFile, loadProjectMedia, loadProjectTree, sessionProjectRoot } from "../api.js";
import {
  notifyPanelScopeChanged,
  panelSessionId,
  registerPanelScopeChange,
} from "../state/panel-session.js";
import { closeBenchmarkTranscript, openBenchmarkTranscript } from "../state/bench-transcript.js";
// Imported for its registration side effect: the dock reloads its tree when the
// panel's scope moves.
import "../actions/sessions.js";

const THREAD = "session-thread";
const CELL = "benchmark-task:run-1:0:0";
const CELL_ENC = encodeURIComponent(CELL);

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

/// Answer gateway calls by the first rule whose substring matches the request
/// path. Anything unaccounted for fails loudly, so a surprise fetch shows up as
/// the test's failure rather than a silently empty payload.
function answers(rules) {
  invokeMock.mockImplementation((_command, args) => {
    const rule = rules.find(([match]) => String(args.path).includes(match));
    if (!rule) throw new Error(`unexpected gateway path: ${args.path}`);
    return Promise.resolve(JSON.stringify(rule[1]));
  });
}

function requestedPaths() {
  return invokeMock.mock.calls.map(([, args]) => args.path);
}

function stubObjectUrls() {
  const revoked = [];
  globalThis.URL.createObjectURL = () => "blob:mock-1";
  globalThis.URL.revokeObjectURL = (url) => revoked.push(url);
  return revoked;
}

const FILE_TEXT = {
  path: "clockwork-cascade.html",
  language: "html",
  size: 12,
  binary: false,
  truncated: false,
  content: "<html></html>",
};

beforeEach(() => {
  invokeMock.mockReset();
  state.baseUrl = "http://localhost:18789";
  state.token = "test-token";
  state.selectedSessionId = THREAD;
  state.benchTranscript = null;
  state.viewMode = "chat";
  state.explorerScopeId = null;
  state.projectTree = null;
  state.projectTreeLoading = false;
  state.projectTreeError = null;
  state.projectTreeChildren = {};
  state.selectedFilePath = null;
  state.projectFileCache = {};
  state.projectFileLoading = false;
  state.projectFileError = null;
  state.projectDiffCache = {};
  state.projectDiffError = null;
  state.projectDiffNotice = null;
  state.projectFileIndex = null;
  state.projectMediaCache = {};
  // Each test starts with the dock closed: an open Explorer reloads its tree on
  // every scope move, which is exactly what the two dock tests below assert.
  closeSidePanel();
});

afterEach(() => {
  state.benchTranscript = null;
  invokeMock.mockReset();
});

describe("panelSessionId", () => {
  it("is the selected thread when no cell transcript is open", () => {
    expect(panelSessionId()).toBe(THREAD);
  });

  it("is the watched cell while its transcript is on screen", () => {
    state.viewMode = "benchmark-cell";
    state.benchTranscript = { sessionId: CELL, messages: [] };
    expect(panelSessionId()).toBe(CELL);
  });

  it("stays on the thread when a drilled-in cell was left behind", () => {
    // A rail tab switch clears `viewMode` without dropping the cell's rows; the
    // dock must follow what is on screen, not what lingers in state.
    state.benchTranscript = { sessionId: CELL, messages: [], runLive: false };
    expect(panelSessionId()).toBe(THREAD);
  });

  it("is empty when nothing is open, so no read is issued at all", async () => {
    state.selectedSessionId = null;
    expect(panelSessionId()).toBe("");
    expect(await loadProjectTree()).toBeNull();
    expect(requestedPaths()).toEqual([]);
  });
});

describe("the explorer reads the session on screen", () => {
  it("reads the selected thread's workspace, unchanged", async () => {
    answers([["/project/file", FILE_TEXT]]);
    await loadProjectFile("README.md");
    expect(requestedPaths()).toEqual([
      `/api/v1/sessions/${THREAD}/project/file?path=README.md`,
    ]);
  });

  it("reads the watched cell's workspace, not the thread's", async () => {
    state.viewMode = "benchmark-cell";
    state.benchTranscript = { sessionId: CELL, messages: [] };
    answers([["/project/file", { ...FILE_TEXT, binary: true, content: "" }]]);

    await loadProjectFile("clockwork-cascade.html");

    expect(requestedPaths()).toEqual([
      `/api/v1/sessions/${CELL_ENC}/project/file?path=clockwork-cascade.html`,
    ]);
  });

  it("reads the cell's tree and media on request", async () => {
    state.viewMode = "benchmark-cell";
    state.benchTranscript = { sessionId: CELL, messages: [] };
    answers([
      ["/project/tree", { session_id: CELL, entries: [{ name: "clockwork-cascade.html", path: "clockwork-cascade.html", kind: "file" }] }],
      ["/project/file/raw", { session_id: CELL, path: "shot.png", mime: "image/png", size: 1, data_base64: "AA==" }],
    ]);

    await loadProjectTree();
    await loadProjectMedia("shot.png");

    expect(requestedPaths()).toEqual([
      `/api/v1/sessions/${CELL_ENC}/project/tree`,
      `/api/v1/sessions/${CELL_ENC}/project/file/raw?path=shot.png`,
    ]);
    expect(state.projectTree.entries).toHaveLength(1);
    expect(state.explorerScopeId).toBe(CELL);
  });
});

describe("a scope change drops the caches it invalidates", () => {
  it("self-heals on the next read, even if nobody announced the move", async () => {
    // The thread's caches, stamped for the thread…
    state.explorerScopeId = THREAD;
    state.projectTree = { session_id: THREAD, entries: [{ name: "Cargo.toml", path: "Cargo.toml", kind: "file" }] };
    state.projectTreeChildren = { crates: [{ name: "agent", path: "crates/agent", kind: "dir" }] };
    state.selectedFilePath = "crates/agent/src/lib.rs";
    state.projectFileCache = { "crates/agent/src/lib.rs": { content: "…" } };
    const revoked = stubObjectUrls();
    state.projectMediaCache = { "shot.png": { objectUrl: "blob:mock-1" } };
    // …and a cell transcript on screen, with no notification at all.
    state.viewMode = "benchmark-cell";
    state.benchTranscript = { sessionId: CELL, messages: [] };
    answers([["/project/file", FILE_TEXT]]);

    await loadProjectFile("clockwork-cascade.html");

    expect(requestedPaths()).toEqual([
      `/api/v1/sessions/${CELL_ENC}/project/file?path=clockwork-cascade.html`,
    ]);
    expect(state.projectTree).toBeNull();
    expect(state.projectTreeChildren).toEqual({});
    expect(state.selectedFilePath).toBe("clockwork-cascade.html");
    expect(Object.keys(state.projectFileCache)).toEqual(["clockwork-cascade.html"]);
    // The thread's object URL is released, not pinned for the process's life.
    expect(revoked).toEqual(["blob:mock-1"]);
    expect(state.projectMediaCache).toEqual({});
    expect(state.explorerScopeId).toBe(CELL);
  });

  it("notifies registered listeners exactly once per real move", () => {
    const listener = vi.fn();
    const unregister = registerPanelScopeChange(listener);
    state.explorerScopeId = THREAD;

    state.viewMode = "benchmark-cell";
    state.benchTranscript = { sessionId: CELL, messages: [] };
    expect(notifyPanelScopeChanged()).toBe(true);
    // A second call with the same transcript on screen is not a move.
    expect(notifyPanelScopeChanged()).toBe(false);
    expect(listener).toHaveBeenCalledTimes(1);
    unregister();
  });

  it("opening a cell moves the dock onto the cell's workspace", async () => {
    openSidePanelTab("explorer");
    answers([
      ["/project/tree", { session_id: CELL, entries: [] }],
      ["/history", []],
      ["/oxloop", null],
    ]);
    state.explorerScopeId = THREAD;
    state.selectedFilePath = "README.md";

    // `openBenchmarkCell` (state/nav.js) sets the view mode before the open;
    // this test drives the transcript open directly.
    state.viewMode = "benchmark-cell";
    openBenchmarkTranscript({ sessionId: CELL, title: "clockwork · qwen" });
    await flush();

    expect(state.explorerScopeId).toBe(CELL);
    expect(state.selectedFilePath).toBeNull();
    // The dock's open Explorer re-read the tree under the cell's scope.
    expect(requestedPaths()).toContain(`/api/v1/sessions/${CELL_ENC}/project/tree`);
  });

  it("closing the cell hands the panel back to the thread", async () => {
    openSidePanelTab("explorer");
    answers([
      ["/project/tree", { session_id: THREAD, entries: [] }],
      ["/history", []],
      ["/oxloop", null],
    ]);
    state.viewMode = "benchmark-cell";
    state.benchTranscript = { sessionId: CELL, messages: [] };
    state.explorerScopeId = CELL;
    state.projectTree = { session_id: CELL, entries: [] };

    closeBenchmarkTranscript();
    await flush();

    expect(state.explorerScopeId).toBe(THREAD);
    expect(state.projectTree?.session_id).toBe(THREAD);
    expect(requestedPaths()).toContain(`/api/v1/sessions/${THREAD}/project/tree`);
  });
});

describe("sessionProjectRoot", () => {
  it("answers a cell's own root once and reuses it", async () => {
    const root = "/var/folders/t/oxagent/benchmark-workspaces/r1/target-1-task-0";
    answers([["/project", { session_id: CELL, project_root: root }]]);

    expect(await sessionProjectRoot(CELL)).toBe(root);
    expect(await sessionProjectRoot(CELL)).toBe(root);
    // One read: a cell's workspace is fixed for the cell's life.
    expect(requestedPaths()).toEqual([`/api/v1/sessions/${CELL_ENC}/project`]);
  });

  it("answers empty when the session declares no root", async () => {
    answers([["/project", { session_id: THREAD, project_root: null }]]);
    expect(await sessionProjectRoot(THREAD)).toBe("");
  });
});
