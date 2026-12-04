// Submit-path round-trip tests for the two smallest session modals:
// Rename Thread (data-form="rename-session") and Thread Workspace
// (data-form="workspace"). The audit's per-form round-trip family is
// human-gated; this starts closing it for the simple PATCH modals, walking
// each end to end through the real open handler, the real form DOM, and the
// real delegated submit listener — asserting the gateway call, the
// blank-clears contract (workspace), and the modal close.

import { describe, it, expect, beforeEach } from "vitest";
import { state, modal, invokeMock } from "./_harness.js";
import "../actions.js";
import { clicks } from "../actions/sessions.js";

function stubGateway(routes) {
  invokeMock.mockImplementation((cmd, options) => {
    const path = options?.path || "";
    for (const fragment of Object.keys(routes)) {
      if (path.includes(fragment)) {
        return Promise.resolve(typeof routes[fragment] === "string" ? routes[fragment] : JSON.stringify(routes[fragment]));
      }
    }
    return Promise.resolve("{}");
  });
}
function flush() {
  return new Promise((resolve) => setTimeout(resolve, 0));
}
function called(path, method) {
  return invokeMock.mock.calls.some(([, options]) => options?.path === path && options?.method === method);
}

beforeEach(() => {
  invokeMock.mockReset();
  if (modal.open) modal.close();
  state.selectedSessionId = "sess-1";
  state.sessions = [{ session_id: "sess-1", title: "Old name", project_root: "" }];
  state.contextMenu = null;
});

describe("Rename Thread modal — submit round-trip", () => {
  it("opening from the click handler prefills the current title", () => {
    clicks["rename-session"]({ target: { dataset: {} } });
    const form = document.querySelector('[data-form="rename-session"]');
    expect(form).not.toBeNull();
    expect(form.querySelector('[name="title"]').value).toBe("Old name");
    expect(form.querySelector('[name="session_id"]').value).toBe("sess-1");
  });

  it("submit sends the PATCH and closes the dialog", async () => {
    stubGateway({ "/api/v1/sessions/sess-1": "{}" });
    clicks["rename-session"]({ target: { dataset: {} } });
    const form = document.querySelector('[data-form="rename-session"]');
    form.querySelector('[name="title"]').value = "Renamed";

    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await flush();
    await flush();

    expect(called("/api/v1/sessions/sess-1", "PATCH")).toBe(true);
    expect(modal.open).toBe(false);
  });
});

describe("Thread Workspace modal — submit round-trip", () => {
  it("submit sends the PATCH with the entered root and closes", async () => {
    stubGateway({ "/api/v1/sessions/sess-1/project": "{}" });
    clicks["workspace"]();
    const form = document.querySelector('[data-form="workspace"]');
    expect(form).not.toBeNull();
    form.querySelector('[name="project_root"]').value = "/tmp/new-root";

    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await flush();
    await flush();

    expect(called("/api/v1/sessions/sess-1/project", "PATCH")).toBe(true);
    const call = invokeMock.mock.calls.find(([, options]) => options?.path === "/api/v1/sessions/sess-1/project");
    expect(JSON.parse(call[1].body)).toEqual({ project_root: "/tmp/new-root" });
    expect(modal.open).toBe(false);
  });

  it("blank input clears the override (null project_root)", async () => {
    stubGateway({ "/api/v1/sessions/sess-1/project": "{}" });
    state.sessions[0].project_root = "/tmp/old-root";
    clicks["workspace"]();
    const form = document.querySelector('[data-form="workspace"]');
    form.querySelector('[name="project_root"]').value = "   ";

    form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await flush();
    await flush();

    const call = invokeMock.mock.calls.find(([, options]) => options?.path === "/api/v1/sessions/sess-1/project");
    expect(JSON.parse(call[1].body)).toEqual({ project_root: null });
    expect(modal.open).toBe(false);
  });
});
