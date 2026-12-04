// Tests for the Undo Last Edit quick action (actions/sessions.js): it
// restores the NEWEST checkpoint (the `/undo` slash's desktop sibling),
// confirms first, and surfaces "nothing to undo" honestly.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock } from "../test/_harness.js";
import { clicks } from "../actions/sessions.js";
import "../actions.js"; // registers the document-level submit listener confirmModal rides

beforeEach(() => {
  invokeMock.mockReset();
  state.selectedSessionId = "s1";
  state.sessions = [{ session_id: "s1", title: "T" }];
  document.querySelector("#modal").close();
  document.querySelector("#modalContent").innerHTML = "";
});

describe("undo-last-edit", () => {
  it("restores the newest checkpoint after confirmation", async () => {
    const newestHash = "c".repeat(40);
    invokeMock
      .mockResolvedValueOnce(JSON.stringify({
        checkpoints: [
          { hash: newestHash, subject: "auto: before apply_patch" },
          { hash: "b".repeat(40), subject: "oxagent checkpoint root" },
        ],
      }))
      .mockResolvedValueOnce(JSON.stringify({
        snapshot: { hash: newestHash },
        reverted: ["src/auth.rs", "src/api.rs"],
      }));
    await clicks["undo-last-edit"]({ target: { dataset: {} } });
    // Confirm dialog shown with the newest hash's restore pending.
    const restoreCall = invokeMock.mock.calls.find((c) => c[0] === "gateway_request");
    expect(restoreCall[1].method).toBe("GET");
    expect(restoreCall[1].path).toContain("/checkpoints");
    // Submit the confirm form (the same path a user's Confirm click takes).
    const form = document.querySelector('#modalContent form[data-form="confirm"]');
    expect(form).not.toBeNull();
    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await new Promise((r) => setTimeout(r, 0));
    const restore = invokeMock.mock.calls.find((c) => c[1]?.method === "POST" && c[1]?.path?.includes("/restore"));
    expect(restore).toBeTruthy();
    expect(JSON.parse(restore[1].body).hash).toBe(newestHash);
  });

  it("says nothing to undo when there are no checkpoints", async () => {
    invokeMock.mockResolvedValue(JSON.stringify({ checkpoints: [] }));
    await clicks["undo-last-edit"]({ target: { dataset: {} } });
    const toasts = state.toasts || [];
    expect(toasts.some((t) => String(t.message || "").includes("Nothing to undo"))).toBe(true);
  });
});
