// A scoped read of a path the gateway cannot resolve — a file a run created
// and a later run removed. The Review tab used to sit on
// "Path not found in workspace: Scripts/last_crash.sh" with a Retry button
// that re-asked a question whose answer could not change; the panel now drops
// the dead scope, says why, and reads the parent scope ONCE. Retry is for the
// transient classes (a timeout, a restarted gateway) and stays for those.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock } from "./_harness.js";
import { loadProjectDiff, loadProjectFile } from "../api.js";
import { isMissingPathError } from "../state/project-diff.js";
import { reviewPanelBody, fileViewerBody } from "../render/project.js";

/// Answer every gateway_request with a JSON error body, the way `gateway()`
/// receives a failed HTTP response.
const failWith = (message, status = 404) => {
  invokeMock.mockImplementation(() =>
    Promise.resolve({ status, body: JSON.stringify({ error: message }) })
  );
};

beforeEach(() => {
  invokeMock.mockReset();
  state.baseUrl = "http://localhost:18789";
  state.token = "test-token";
  state.selectedSessionId = "s1";
  // The panel's scope stamp. The Explorer's caches — the tree, the file bytes,
  // the diff scopes, the file focus — belong to one workspace, so every read
  // re-stamps the scope and drops them when it moved. A fixture that seeds one
  // of those caches states which scope owns it; without the stamp the first
  // read sees a *change* (unstamped → "s1") and clears exactly what the fixture
  // set up.
  state.explorerScopeId = "s1";
  state.selectedFilePath = null;
  state.projectDiffCache = {};
  state.projectDiffError = null;
  state.projectDiffNotice = null;
  state.projectDiffLoading = false;
  state.projectFileCache = {};
  state.projectFileError = null;
  state.projectFileLoading = false;
});

describe("isMissingPathError", () => {
  it("matches the gateway's two not-found dialects and nothing else", () => {
    expect(isMissingPathError("Path not found in workspace: Scripts/last_crash.sh")).toBe(true);
    expect(isMissingPathError("Path not found: /etc/nope.png")).toBe(true);
    // Transient classes must keep their Retry.
    expect(isMissingPathError("Request failed (HTTP 504): upstream timeout")).toBe(false);
    expect(isMissingPathError("Gateway error (HTTP 503) — it may still be starting up")).toBe(false);
    expect(isMissingPathError("")).toBe(false);
    expect(isMissingPathError(undefined)).toBe(false);
  });
});

describe("a scoped diff whose path is gone", () => {
  it("drops the dead scope and re-reads the whole tree exactly once", async () => {
    state.selectedFilePath = "Scripts/last_crash.sh";
    state.projectDiffCache = {
      "Scripts/last_crash.sh": { files: [{ old_path: "Scripts/last_crash.sh", kind: "added" }] },
    };
    const requested = [];
    invokeMock.mockImplementation((_command, args) => {
      requested.push(args.path);
      if (requested.length === 1) {
        return Promise.resolve({
          status: 404,
          body: JSON.stringify({ error: "Path not found in workspace: Scripts/last_crash.sh" }),
        });
      }
      return Promise.resolve({
        status: 200,
        body: JSON.stringify({ session_id: "s1", files: [], file_count: 0 }),
      });
    });

    await loadProjectDiff("Scripts/last_crash.sh");
    // One retry, on the parent scope — not a Retry button and not a loop.
    await vi.waitFor(() => {
      expect(requested.length).toBe(2);
    });
    expect(requested[1]).toBe("/api/v1/sessions/s1/project/diff");
    expect(state.selectedFilePath).toBeNull();
    expect(state.projectDiffCache["Scripts/last_crash.sh"]).toBeUndefined();
    expect(state.projectDiffError).toBeNull();
    expect(state.projectDiffNotice).toContain("is not in the workspace any more");
  });

  it("renders the notice over the recovered scope, with no Retry", () => {
    state.projectDiffNotice = "Scripts/last_crash.sh is not in the workspace any more — showing the whole working tree.";
    state.projectDiffCache = { __full__: { files: [] } };
    const body = reviewPanelBody();
    expect(body).toContain("is not in the workspace any more");
    expect(body).not.toContain('data-action="retry-load-diff"');
  });

  it("keeps Retry for a transient failure on a scoped read", async () => {
    state.selectedFilePath = "src/lib.rs";
    failWith("Request failed (HTTP 504): upstream timeout", 504);

    await loadProjectDiff("src/lib.rs");
    expect(state.projectDiffError).toContain("HTTP 504");
    // The scope survives — the file is there, the gateway just could not answer.
    expect(state.selectedFilePath).toBe("src/lib.rs");
    expect(state.projectDiffNotice).toBeNull();
    expect(reviewPanelBody()).toContain('data-action="retry-load-diff"');
  });
});

describe("a file view whose path is gone", () => {
  it("drops the stale cache entry and offers no Retry", async () => {
    state.selectedFilePath = "Scripts/last_crash.sh";
    state.projectFileCache = {
      "Scripts/last_crash.sh": {
        path: "Scripts/last_crash.sh", language: "text", size: 12, binary: false, content: "old\n",
      },
    };
    failWith("Path not found in workspace: Scripts/last_crash.sh");

    await loadProjectFile("Scripts/last_crash.sh");
    expect(state.projectFileCache["Scripts/last_crash.sh"]).toBeUndefined();
    const body = fileViewerBody();
    expect(body).toContain("Path not found in workspace");
    expect(body).toContain("Pick another file in the explorer");
    expect(body).not.toContain('data-action="retry-load-file"');
  });

  it("keeps Retry for a transient file failure", async () => {
    state.selectedFilePath = "src/lib.rs";
    failWith("Request failed (HTTP 500)", 500);

    await loadProjectFile("src/lib.rs");
    const body = fileViewerBody();
    expect(body).toContain('data-action="retry-load-file"');
    expect(body).toContain("Retry");
  });
});
