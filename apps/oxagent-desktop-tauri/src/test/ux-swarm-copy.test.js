// Copy-truth pin for the Grug swarm surfaces (apps/oxagent-desktop-tauri/AGENTS.md):
// Grug swarm is Off/On — never a persisted third "mode" — and a deliberate
// launch is the popover's "Run as Swarm…" quick action. Visible labels,
// tooltips, and aria text that say "Swarm mode" contradict the contract.

import { describe, it, expect, beforeEach } from "vitest";
import { state, parse, chat } from "./_harness.js";
import {
  agentsLabelFor,
  agentsPill,
  swarmBanner,
  swarmEmptyNudge,
  swarmHint,
  swarmSettingsModal,
} from "../render/swarm.js";
import { swarmActivityWindow, swarmWindowBody } from "../render/swarm-window.js";
import { renderChat } from "../render/chat.js";

/// Every operator-visible string in a fragment: text content plus the
/// accessible/help attributes. Class names like `.swarm-mode-desc` are markup,
/// not copy, so they stay out of this check.
function visibleCopy(root) {
  const parts = [root.textContent || ""];
  for (const el of root.querySelectorAll("[aria-label], [title], [placeholder], [alt]")) {
    for (const attr of ["aria-label", "title", "placeholder", "alt"]) {
      const value = el.getAttribute(attr);
      if (value) parts.push(value);
    }
  }
  return parts.join("\n");
}

function expectNoSwarmMode(root) {
  expect(visibleCopy(root)).not.toMatch(/swarm[\s-]+mode/i);
}

beforeEach(() => {
  localStorage.clear();
  state.selectedSessionId = "s1";
  state.sessions = [{ session_id: "s1", title: "Thread", message_count: 0, agent_id: "planner" }];
  state.providerConfig = {
    providers: [
      { agent_id: "planner", display_name: "Planner", model: "planner-model", role: "big", max_iterations: 15 },
      { agent_id: "worker", display_name: "Worker", model: "worker-model", role: "small", max_iterations: 15 },
    ],
  };
  state.fleet = { agents: [{ agent_id: "planner", display_name: "Planner", healthy: true }] };
  state.info = { model: "planner-model" };
  state.agentsMode = {};
  state.swarmLaunchArmed = {};
  state.pickerAuto = {};
  state.grugRosters = {};
  state.swarm = null;
  state.swarmConfig = null;
  state.swarmWorkerCounts = {};
  state.swarmWorkerRosters = {};
  state.swarmWorkerReasoning = {};
  state.swarmCrews = null;
  state.swarmCrewsError = null;
  state.swarmLoadedCrew = {};
  state.workspaceGit = null;
  state.todos = [];
  state.centerTab = "chat";
  state.viewMode = "chat";
  state.history = [];
  state.drafts = { s1: "" };
  state.attachments = [];
  state.pendingMessage = null;
  state.sendingSessionId = null;
  state.streaming = null;
  state.messageQueue = {};
  state.editingMessageIndex = null;
  state.error = null;
  state.floatWindows = state.floatWindows || {};
  if (state.floatWindows.swarm) state.floatWindows.swarm.open = false;
});

describe("swarm copy truth — Off/On, not a persisted mode", () => {
  it("names the two Grug states Off/On and invents no third state", () => {
    const node = parse(agentsPill("s1"));
    expectNoSwarmMode(node);
    const items = [...node.querySelectorAll('[data-action="set-agents-mode"]')];
    expect(items.map((item) => item.dataset.value)).toEqual(["off", "on"]);
    expect(items.map((item) => item.querySelector(".composer-menu-name").textContent))
      .toEqual(["Grug swarm off", "Grug swarm on"]);
    expect(agentsLabelFor("off")).toBe("Grug swarm off");
    expect(agentsLabelFor("on")).toBe("Grug swarm on");
    // An unknown stored value never surfaces a "swarm" mode label.
    expect(agentsLabelFor("swarm")).toBe("Grug swarm off");
  });

  it("offers \"Run as Swarm…\" as an action, not a third radio state", () => {
    const node = parse(agentsPill("s1"));
    const launch = node.querySelector('[data-action="arm-swarm-launch"]');
    expect(launch).not.toBeNull();
    expect(launch.querySelector(".composer-menu-name").textContent).toBe("Run as Swarm…");
    expect(launch.getAttribute("role")).toBe("menuitem");
    expect(launch.hasAttribute("aria-checked")).toBe(false);
    expect(launch.dataset.value).toBeUndefined();
    expect(visibleCopy(launch)).not.toMatch(/mode/i);
  });

  it("On reads as Grug swarm on, never as a mode badge", () => {
    state.agentsMode = { s1: "on" };
    const node = parse(agentsPill("s1"));
    expect(visibleCopy(node)).toContain("Grug swarm on");
    expectNoSwarmMode(node);
  });

  it("every swarm surface avoids the \"Swarm mode\" phrasing in visible text and tooltips", () => {
    state.agentsMode = { s1: "on" };
    state.swarmWorkerCounts = { s1: 2 };
    state.swarmConfig = { max_workers: 8, default_workers: 2 };
    const surfaces = [agentsPill("s1")];

    // Empty-state nudge (Grug off, no messages, no launch armed).
    state.agentsMode = {};
    surfaces.push(swarmEmptyNudge());
    state.agentsMode = { s1: "on" };

    // Armed launch bar.
    state.swarmLaunchArmed = { s1: true };
    state.drafts = { s1: "ship it" };
    surfaces.push(swarmHint("s1"));

    // Live banner and terminal summary card.
    state.swarm = { sessionId: "s1", status: "running", goal: "ship it", waves: {}, seq: 0, startedAt: Date.now() };
    surfaces.push(swarmBanner());
    state.swarm = {
      sessionId: "s1", status: "completed", goal: "ship it", waves: {}, seq: 0,
      startedAt: Date.now(), finishedAt: Date.now(),
    };
    surfaces.push(swarmBanner());

    // Delegation window body and chrome.
    state.swarm = null;
    state.floatWindows.swarm = { ...(state.floatWindows.swarm || {}), open: true };
    surfaces.push(swarmWindowBody());
    surfaces.push(swarmActivityWindow());

    // Workers & permissions modal (mounted into the shell dialog).
    swarmSettingsModal();
    const modal = document.querySelector("#modalContent") || document.querySelector("#modal");
    expect(modal).not.toBeNull();
    surfaces.push(modal.innerHTML);

    for (const html of surfaces) {
      expect(html).toBeTruthy();
      expectNoSwarmMode(parse(html));
    }
  });

  it("the armed composer carries the launch wording with no \"Swarm mode\" string", () => {
    state.agentsMode = { s1: "on" };
    state.swarmLaunchArmed = { s1: true };
    state.drafts = { s1: "ship it" };
    renderChat();
    const root = parse(chat.innerHTML);
    expectNoSwarmMode(root);
    expect(root.querySelector('textarea[data-input="draft"]').getAttribute("placeholder"))
      .toContain("Swarm goal");
    expect(root.querySelector('[data-form="send-message"] button[type="submit"]').textContent)
      .toBe("Launch swarm");
  });
});
