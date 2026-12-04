// Tests for the Show in Finder flow: the menu item appears only for sessions
// with a project root, and the action invokes the Tauri reveal command.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock } from "../test/_harness.js";
import { moreToolsModal } from "./_internal.js";
import { clicks } from "../actions/sessions.js";

beforeEach(() => {
  state.selectedSessionId = "s1";
  state.sessions = [
    { session_id: "s1", title: "T", project_root: "/tmp/ws/s1" },
    { session_id: "s2", title: "T2", project_root: null },
  ];
  invokeMock.mockReset();
});

describe("reveal-workspace", () => {
  it("includes Show in Finder only for sessions with a project root", () => {
    // Show in Finder lives in the More-tools drill-down's workspace group —
    // read the rendered modal the way the user sees it.
    moreToolsModal("s1");
    const reveal = document.querySelector("#modalContent").querySelector('.tool-list-btn[data-action="reveal-workspace"]');
    expect(reveal).toBeTruthy();
    expect(reveal.dataset.path).toBe("/tmp/ws/s1");

    moreToolsModal("s2");
    expect(document.querySelector("#modalContent").querySelector('.tool-list-btn[data-action="reveal-workspace"]')).toBeNull();
  });

  it("invokes the Tauri reveal command with the session path", async () => {
    invokeMock.mockResolvedValue(null);
    await clicks["reveal-workspace"]({ target: { dataset: { path: "/tmp/ws/s1" } } });
    const call = invokeMock.mock.calls.find((c) => c[0] === "reveal_in_finder");
    expect(call).toBeTruthy();
    expect(call[1].path).toBe("/tmp/ws/s1");
  });
});
