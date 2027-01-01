import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { invokeMock, modal, state } from "./_harness.js";
import { closeModal } from "../render/_internal.js";
import { settingsModal } from "../render/providers.js";
import { agentsPill } from "../render/swarm.js";
import { getAgentsMode, getSwarmLaunchArmed } from "../state/core.js";
import { clicks } from "../actions/shell.js";
import { clicks as swarmClicks } from "../actions/swarm.js";
import { loadCore } from "../api.js";

const button = (mode) => modal.querySelector(`[data-action="grug-default"][data-enabled="${mode}"]`);

beforeEach(() => {
  invokeMock.mockReset();
  localStorage.removeItem("oxagent.agentsMode");
  state.settingsTab = "advanced";
  state.swarmConfig = { default_on: false };
  state.selectedSessionId = "chat";
  state.sessions = [{ session_id: "child", parent_session_id: "chat" }];
  state.agentsMode = {};
  state.grugRosters = {
    chat: { surface: "auto", roster: { workers: ["a"] } },
    optedOut: { surface: "off" },
    optedIn: { surface: "on" },
  };
});

afterEach(() => {
  closeModal();
  state.swarmConfig = null;
});

describe("Grug Swarm default", () => {
  it("loads the gateway preference without opening Swarm Settings", async () => {
    invokeMock.mockImplementation(async (_, { path }) => ({
      status: 200,
      body: JSON.stringify(path === "/api/v1/swarm-settings" ? { default_on: true } : { sessions: [] }),
    }));
    await loadCore();
    expect(getAgentsMode("chat")).toBe("on");
  });

  it("updates inherited chats, not pinned sessions, children or launch arms", async () => {
    settingsModal();
    expect(button("off").getAttribute("aria-pressed")).toBe("true");
    for (const mode of ["on", "off"]) {
      const value = { default_on: mode === "on" };
      invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify(value) });
      await clicks["grug-default"]({ target: button(mode) });
      expect(invokeMock).toHaveBeenCalledWith("gateway_request", expect.objectContaining({
        path: "/api/v1/swarm-settings", method: "PATCH", body: JSON.stringify(value),
      }));
      expect(button(mode).getAttribute("aria-pressed")).toBe("true");
      expect(getAgentsMode("chat")).toBe(mode);
      expect(getAgentsMode("new")).toBe(mode);
      expect(getAgentsMode("child")).toBe("off");
      expect(getAgentsMode("optedOut")).toBe("off");
      expect(getAgentsMode("optedIn")).toBe("on");
      expect(getSwarmLaunchArmed("chat")).toBe(false);
      expect(state.agentsMode).toEqual({});
      expect(state.grugRosters.chat.roster.workers).toEqual(["a"]);
    }
  });

  it("keeps the saved choice on failure and does not guess if unavailable", async () => {
    settingsModal();
    invokeMock.mockResolvedValue({ status: 500, body: JSON.stringify({ error: "not saved" }) });
    await clicks["grug-default"]({ target: button("on") });
    expect(button("off").getAttribute("aria-pressed")).toBe("true");
    expect(getAgentsMode("chat")).toBe("off");
    expect(state.toasts.some((toast) => toast.message.includes("not saved"))).toBe(true);
    state.swarmConfig = null;
    settingsModal();
    expect(button("on")?.disabled ?? true).toBe(true);
  });

  it("does not claim an inherited On was disabled after a failed session save", async () => {
    state.swarmConfig.default_on = true;
    invokeMock.mockResolvedValue({ status: 500, body: JSON.stringify({ error: "not saved" }) });
    await swarmClicks["set-agents-mode"]({ target: { dataset: { value: "off" } } });
    expect(getAgentsMode("chat")).toBe("on");
    expect(state.agentsMode.chat).toBeUndefined();
  });

  it("can return a pinned thread to the default without clearing worker choices", async () => {
    state.swarmConfig.default_on = true;
    state.grugRosters.chat.surface = "off";
    state.agentsMode.chat = "off";
    expect(agentsPill("chat")).toContain('data-action="reset-grug-mode"');
    invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ surface: "auto" }) });
    await swarmClicks["reset-grug-mode"]();
    expect(JSON.parse(invokeMock.mock.calls[0][1].body)).toEqual({ roster: { surface: "auto" } });
    expect(state.grugRosters.chat.roster.workers).toEqual(["a"]);
    expect(getAgentsMode("chat")).toBe("on");
    expect(state.agentsMode.chat).toBeUndefined();
    expect(JSON.parse(localStorage.getItem("oxagent.agentsMode")).chat).toBe("auto");
    expect(agentsPill("chat")).not.toContain('data-action="reset-grug-mode"');
  });
});
