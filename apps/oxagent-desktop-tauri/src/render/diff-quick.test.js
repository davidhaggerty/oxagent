// Tests for the Diff Last Edit quick action (actions/sessions.js): it fetches
// the newest checkpoint's diff and renders it in a simple modal; the
// no-checkpoints state surfaces honestly.

import { describe, it, expect, beforeEach } from "vitest";
import { state, invokeMock, modal } from "../test/_harness.js";
import { clicks } from "../actions/sessions.js";

beforeEach(() => {
  invokeMock.mockReset();
  state.selectedSessionId = "s1";
  state.sessions = [{ session_id: "s1", title: "T" }];
  document.querySelector("#modal").close();
  document.querySelector("#modalContent").innerHTML = "";
});

describe("diff-last-edit", () => {
  it("renders the newest checkpoint's diff in a modal", async () => {
    const newestHash = "c".repeat(40);
    invokeMock
      .mockResolvedValueOnce(JSON.stringify({
        checkpoints: [
          { hash: newestHash, subject: "auto: before apply_patch" },
          { hash: "b".repeat(40), subject: "oxagent checkpoint root" },
        ],
      }))
      .mockResolvedValueOnce(JSON.stringify({ diff: "--- a/src/auth.rs\n+++ b/src/auth.rs\n@@ -1,2 +1,3 @@" }));
    await clicks["diff-last-edit"]({ target: { dataset: {} } });
    const content = modal.querySelector("#modalContent");
    expect(content.textContent).toContain("Last Edit Diff");
    expect(content.textContent).toContain(newestHash.slice(0, 12));
    expect(content.textContent).toContain("src/auth.rs");
    const calls = invokeMock.mock.calls.filter((c) => c[0] === "gateway_request");
    expect(calls.length).toBe(2);
    expect(calls[1][1].path).toContain(`/checkpoints/${newestHash}/diff`);
  });

  it("renders the no-changes state when the diff is empty", async () => {
    invokeMock
      .mockResolvedValueOnce(JSON.stringify({ checkpoints: [{ hash: "a".repeat(40), subject: "auto: before edit" }] }))
      .mockResolvedValueOnce(JSON.stringify({ diff: "" }));
    await clicks["diff-last-edit"]({ target: { dataset: {} } });
    expect(modal.querySelector("#modalContent").textContent).toContain("No changes since the last checkpoint.");
  });

  it("says nothing to diff when there are no checkpoints", async () => {
    invokeMock.mockResolvedValue(JSON.stringify({ checkpoints: [] }));
    await clicks["diff-last-edit"]({ target: { dataset: {} } });
    const toasts = state.toasts || [];
    expect(toasts.some((t) => String(t.message || "").includes("Nothing to diff"))).toBe(true);
  });
});
