// The artifact document URL. A benchmark page that imports its vendored library
// is addressed by its own path inside the ticket's scope, because the browser
// resolves the page's relative imports against this URL — get the encoding or the
// trailing shape wrong and a working page renders as a blank pane.

import { describe, it, expect, beforeEach, vi } from "vitest";

const { invokeMock } = await import("./test/_harness.js");
const { artifactDocumentUrl, canvasArtifactDocumentUrl, refreshHistoryTail } = await import("./api.js");
const { state } = await import("./state.js");

describe("artifactDocumentUrl", () => {
  beforeEach(() => {
    state.baseUrl = "http://127.0.0.1:18789";
    state.canvasArtifactPaths = {};
  });

  it("addresses a benchmark page by its own path inside the ticket scope", () => {
    expect(artifactDocumentUrl("http://x", "s1", "t1", "tok", "pagoda.html")).toBe(
      "http://x/api/v1/canvas/artifacts/s1/t1/tok/pagoda.html",
    );
  });

  it("encodes each path segment but keeps the separators", () => {
    expect(artifactDocumentUrl("http://x", "s1", "t1", "tok", "fixtures/a b/x.js")).toBe(
      "http://x/api/v1/canvas/artifacts/s1/t1/tok/fixtures/a%20b/x.js",
    );
    // A leading "./" is dropped rather than encoded into the path.
    expect(artifactDocumentUrl("http://x", "s1", "t1", "tok", "./pagoda.html")).toBe(
      "http://x/api/v1/canvas/artifacts/s1/t1/tok/pagoda.html",
    );
  });

  it("stays the plain document URL when no artifact path is known", () => {
    expect(artifactDocumentUrl("http://x", "s1", "t1", "tok", undefined)).toBe(
      "http://x/api/v1/canvas/artifacts/s1/t1/tok",
    );
  });

  it("returns null without a ticket — never a URL that cannot serve", () => {
    expect(artifactDocumentUrl("http://x", "s1", "t1", "", "pagoda.html")).toBeNull();
  });

  it("uses the persisted artifact path from a fresh snapshot", () => {
    expect(canvasArtifactDocumentUrl("s1", { id: "t1", artifact_token: "tok", artifact_path: "scene/pagoda.html" })).toBe(
      "http://127.0.0.1:18789/api/v1/canvas/artifacts/s1/t1/tok/scene/pagoda.html",
    );
  });

  it("folds the remembered artifact path into the panel's URL", () => {
    state.canvasArtifactPaths = { t1: "pagoda.html" };
    expect(canvasArtifactDocumentUrl("s1", { id: "t1", artifact_token: "tok" })).toBe(
      "http://127.0.0.1:18789/api/v1/canvas/artifacts/s1/t1/tok/pagoda.html",
    );
    // A tab with no remembered path keeps the one-document form.
    expect(canvasArtifactDocumentUrl("s1", { id: "t2", artifact_token: "tok2" })).toBe(
      "http://127.0.0.1:18789/api/v1/canvas/artifacts/s1/t2/tok2",
    );
  });
});

// The click-triggered tail re-read: a run persists each tool result as the call
// lands, but the client reloads history at run boundaries, so a live row's
// change is on the gateway and not yet in the transcript. This read is how a
// click asks for it — and the two ways it must refuse to touch the window.
describe("refreshHistoryTail", () => {
  const page = (rows) => ({ status: 200, body: JSON.stringify({ history: rows, history_total: rows.length, history_offset: 0 }) });

  beforeEach(() => {
    invokeMock.mockReset();
    state.selectedSessionId = "s1";
    state.history = [{ id: 1, role: "user", content: "go" }];
    state.historyOffset = 0;
    state.historyTotal = 1;
    state.historyWindowSide = "tail";
  });

  it("folds the newest rows into the loaded transcript", async () => {
    invokeMock.mockResolvedValue(page([
      { id: 1, role: "user", content: "go" },
      { id: 2, role: "tool", tool_call_id: "call-1", tool_results: [{ data: { file_diffs: [] } }] },
    ]));
    await expect(refreshHistoryTail()).resolves.toBe(true);
    expect(state.history.map((row) => row.id)).toEqual([1, 2]);
    expect(state.historyTotal).toBe(2);
  });

  it("leaves a head window alone — the operator is reading the thread's start", async () => {
    state.historyWindowSide = "head";
    state.historyOffset = 40;
    await expect(refreshHistoryTail()).resolves.toBe(false);
    expect(invokeMock).not.toHaveBeenCalled();
    expect(state.history.map((row) => row.id)).toEqual([1]);
    expect(state.historyWindowSide).toBe("head");
  });

  it("never clears the transcript on an empty page", async () => {
    invokeMock.mockResolvedValue(page([]));
    await expect(refreshHistoryTail()).resolves.toBe(false);
    expect(state.history.map((row) => row.id)).toEqual([1]);
  });

  it("reports a failed read instead of throwing at the click", async () => {
    invokeMock.mockResolvedValue({ status: 500, body: JSON.stringify({ error: "boom" }) });
    await expect(refreshHistoryTail()).resolves.toBe(false);
    expect(state.history.map((row) => row.id)).toEqual([1]);
  });
});
