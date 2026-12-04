// The delete confirm — the destructive twin of Archive.
//
// Delete DROPS the profile row (and any OxAgent-owned key with it); Archive only
// stops offering it. The two used to read as near-identical actions in the UI,
// so this dialog has to name the difference: what survives, what goes, and the
// reversible write offered in place instead of making the operator back out and
// re-find the row. Threads pinned to a deleted profile fall back to the default
// (the gateway drops a pin that no longer resolves), which is the one claim worth
// pinning down here.
//
// The archive write this hands off to is covered in providers.test.js.

import { describe, it, expect, beforeEach } from "vitest";
import { state, invokeMock } from "../test/_harness.js";
import { clicks } from "./shell.js";
import { popPendingConfirm } from "../render/_internal.js";

// The handler reads only the clicked control's agent id, so the target is the
// button's dataset rather than a rendered row.
function deleteTarget(agent = "free") {
  return { dataset: { agent } };
}

beforeEach(() => {
  invokeMock.mockReset();
  state.toasts = [];
  state.providerConfig = {
    providers: [
      { agent_id: "free", display_name: "Free", role: "big" },
      { agent_id: "local", display_name: "Local", role: "big" },
    ],
    connections: [],
  };
});

describe("delete-provider", () => {
  it("says what is kept and what is lost, and offers archiving instead", () => {
    clicks["delete-provider"]({ target: deleteTarget() });

    const content = document.querySelector("#modalContent");
    expect(content).not.toBeNull();
    const text = content.textContent;
    expect(text).toContain("free");
    expect(text).toContain("Kept");
    expect(text).toContain("Lost");
    expect(text).toContain("fall back");
    // The reversible write sits in the dialog, not one navigation away.
    const escape = content.querySelector('[data-action="archive-instead"]');
    expect(escape).not.toBeNull();
    expect(escape.dataset.agent).toBe("free");
  });

  it("deletes on confirm and names the repaired default", async () => {
    invokeMock.mockResolvedValue(JSON.stringify({
      providers: [{ agent_id: "local", display_name: "Local", role: "big" }],
      connections: [],
      default_agent_repaired_to: "local",
    }));

    clicks["delete-provider"]({ target: deleteTarget() });
    const confirm = popPendingConfirm();
    expect(typeof confirm).toBe("function");
    await confirm();

    const call = invokeMock.mock.calls.find(([, options]) => options?.method === "DELETE");
    expect(call).toBeTruthy();
    expect(call[1].path).toBe("/api/v1/provider-config/providers/free");
    // A default left on the deleted profile would point every unpinned send at
    // a name the pool cannot resolve, so the replacement is announced.
    expect(JSON.stringify(state.toasts.at(-1) ?? "")).toContain("local");
  });

  it("ignores a target with no agent", () => {
    clicks["delete-provider"]({ target: { dataset: {} } });
    expect(document.querySelector("#modalContent .confirm-body")).toBeNull();
  });
});
