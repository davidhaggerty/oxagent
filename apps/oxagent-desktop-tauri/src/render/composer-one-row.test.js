// The one-row composer contract: a single calm footer at ONE interface level
// (the Simple/Advanced split is gone — calm is a property of the default
// state, power lives one popover deeper). Under test:
//   - Footer inventory: attach, model picker, thinking picker, Agents pill
//     (icon-only at Solo), permission pill (icon-only), the Autonomous
//     toggle pill, context gauge, ⋯ overflow, the ONE action pill, Send —
//     exactly one row, and no hint text anywhere in the footer. Mid-run the
//     pill is Stop (empty box) or Send (words: the interrupt). The Plan
//     button renders only while plan mode is ARMED (/plan is the entry);
//     the Bench pill is NOT in the footer (the thread ⋯ menu's Bench Mode
//     item is the toggle; the armed hint bar shows state).
//   - The Chat/Auto/Swarm mode row is gone: the Agents pill carries Solo /
//     Subagents / Swarm, and Auto routing is armed by the
//     `/auto-pick-model-for-turn` slash command, never by a footer control.
//   - The overflow popover carries Drafts, voice polish, temperature, posture
//     — Autonomous has its own footer pill (its own test file).
// Render-time gating means the DOM the tests query IS the DOM the operator
// sees — no CSS display:none second truth.

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat, parse } from "../test/_harness.js";
import { renderChat } from "../render/chat.js";
import { composerOverflowPill } from "./composer.js";
import { threadMenuItems } from "./_internal.js";
import { setAgentsMode, getAgentsMode, setSwarmLaunchArmed, setBenchmarkModeMirror } from "../state.js";
import { setRenderCallback } from "../state/render-scheduling.js";

beforeEach(() => {
  state.sessions = [{ session_id: "s1", title: "Thread", message_count: 2 }];
  state.selectedSessionId = "s1";
  state.centerTab = "chat";
  state.viewMode = "chat";
  state.error = null;
  state.info = { model: "gpt-4o" };
  state.fleet = { agents: [{ agent_id: "gpt-4o", display_name: "GPT-4o", healthy: true }] };
  state.providerConfig = { providers: [] };
  state.agentsMode = {};
  state.swarmLaunchArmed = {};
  state.pickerAuto = {};
  state.swarm = null;
  state.router = null;
  state.oxloop = null;
  state.attachments = [];
  state.drafts = { s1: "" };
  state.sendingSessionId = null;
  state.streaming = null;
  state.messageQueue = {};
  state.editingMessageIndex = null;
  state.historyLoading = false;
  state.history = [];
  state.lastRun = null;
  state.benchmarkMode = {};
  state.autonomousModes = {};
  state.failoverRosters = {};
  state.planMode = {};
  state.todos = [];
  state.objective = null;
  setRenderCallback(null);
});

function renderIdle() {
  renderChat();
  return chat.querySelector(".composer-footer");
}

describe("the one-row footer", () => {
  it("carries attach, mic, model, thinking, Agents, Autonomous, permission, gauge, ⋯, hint, Send", () => {
    state.autonomousModes = { s1: { value: false } };
    const footer = renderIdle();
    expect(footer.querySelector('[data-action="attach-files"]')).not.toBeNull();
    expect(footer.querySelector('[data-action="voice-toggle"]')).not.toBeNull();
    expect(footer.querySelector(".model-picker")).not.toBeNull();
    expect(footer.querySelector(".agents-pill")).not.toBeNull();
    expect(footer.querySelector(".autonomous-pill")).not.toBeNull();
    expect(footer.querySelector(".perm-pill")).not.toBeNull();
    expect(footer.querySelector(".context-window-icon")).not.toBeNull();
    expect(footer.querySelector(".composer-overflow")).not.toBeNull();
    expect(footer.querySelector('button[type="submit"]')).not.toBeNull();
  });

  it("has no idle Plan button — /plan is the entry; armed plan mode renders it", () => {
    state.planMode = {};
    const footer = renderIdle();
    expect(footer.querySelector('[data-action="toggle-plan-mode"]')).toBeNull();
    state.planMode = { s1: true };
    renderChat();
    const armed = chat.querySelector(".composer-footer");
    const plan = armed.querySelector('[data-action="toggle-plan-mode"]');
    expect(plan).not.toBeNull();
    expect(plan.getAttribute("aria-pressed")).toBe("true");
    state.planMode = {};
  });

  it("has no Bench pill — the thread ⋯ menu's Bench Mode item is the toggle", () => {
    const footer = renderIdle();
    expect(footer.querySelector('[data-action="toggle-benchmark-mode"]')).toBeNull();
    const leaf = threadMenuItems("s1")
      .flatMap((item) => (item?.group ? item.items : [item]))
      .find((item) => item?.action === "toggle-benchmark-mode");
    expect(leaf?.label).toBe("Bench Mode");
    expect(leaf?.dataset.session).toBe("s1");
    // The armed state still shows: the bench hint bar renders above the
    // composer while the mode is on.
    setBenchmarkModeMirror(true, "s1");
    renderIdle();
    expect(chat.querySelector(".composer-notices").textContent).toContain("enchmark");
    setBenchmarkModeMirror(false, "s1");
  });

  it("tucks drafts and temperature into the ⋯ popover — Autonomous is NOT there", () => {
    state.autonomousModes = { s1: { value: true } };
    const node = parse(composerOverflowPill("s1"));
    expect(node.querySelector('[data-action="prompt-drafts"]')).not.toBeNull();
    expect(node.querySelector('[data-action="set-temperature-pill"]')).not.toBeNull();
    expect(node.querySelector('[data-action="set-autonomous"]')).toBeNull();
    expect(node.querySelector('[data-action="add-roster-entry"]')).toBeNull();
  });

  it("carries no hint text — the footer is the pill row plus one action pill", () => {
    const footer = renderIdle();
    expect(footer.querySelector(".composer-hint")).toBeNull();
    expect(footer.textContent).not.toContain("enter send");
  });

  it("mid-run the footer is ONE pill: empty draft → Stop, draft → Send", () => {
    state.streaming = { sessionId: "s1", status: "streaming", content: "" };
    state.sendingSessionId = "s1";
    renderChat();
    let footer = chat.querySelector(".composer-footer");
    // Empty box mid-run: the one pill is Stop — no Send, no second sibling.
    expect(footer.querySelector('[data-action="stop-stream"]')).not.toBeNull();
    expect(footer.querySelector('button[type="submit"]')).toBeNull();
    expect(footer.querySelector('[data-action="busy-send"]')).toBeNull();
    // Words in the box: the same pill flips to Send — the interrupt — and
    // the stop action is gone (the pill, not a sibling, carries it).
    state.drafts = { s1: "interrupt and send this" };
    renderChat();
    footer = chat.querySelector(".composer-footer");
    expect(footer.querySelector('[data-action="busy-send"]')).not.toBeNull();
    expect(footer.querySelector('[data-action="stop-stream"]')).toBeNull();
    expect(footer.querySelector(".steer-btn")).toBeNull();
    expect(footer.textContent).toContain("Send");
  });

  it("an attached gateway run swaps stop-stream for cancel-active-run", () => {
    state.oxloop = { run_id: "r1" };
    state.sendingSessionId = null;
    renderIdle();
    const footer = chat.querySelector(".composer-footer");
    expect(footer.querySelector('[data-action="cancel-active-run"]')).not.toBeNull();
    expect(footer.querySelector('[data-action="stop-stream"]')).toBeNull();
    expect(footer.querySelector('[data-action="busy-send"]')).toBeNull();
  });

  it("mid-run Send rides busy-send, never a raw submit (a submit would 409)", () => {
    const footer = renderIdle();
    expect(footer.querySelector('button[type="submit"]').textContent).toContain("Send");
    state.streaming = { sessionId: "s1", status: "streaming", content: "" };
    state.sendingSessionId = "s1";
    state.drafts = { s1: "interrupt and send this" };
    renderChat();
    const busy = chat.querySelector(".composer-footer");
    expect(busy.querySelector('button[type="submit"]')).toBeNull();
    // One Send: it interrupts and delivers — the steer/queue split is gone.
    expect(busy.querySelector('[data-action="busy-send"]')).not.toBeNull();
    expect(busy.querySelector(".steer-btn")).toBeNull();
  });
});

describe("the Grug pill (Off / On)", () => {
  it("labels the pill with the current state and offers both as set-agents-mode items", () => {
    setAgentsMode("off", "s1");
    renderIdle();
    const node = chat.querySelector(".agents-pill");
    // Off is the calm default: icon-only summary (the aria-label carries the
    // state), no label span widening the footer.
    expect(node.querySelector("summary .perm-pill-label")).toBeNull();
    expect(node.querySelector("summary").getAttribute("aria-label")).toBe("Grug swarm: Grug swarm off");
    const items = [...node.querySelectorAll('[data-action="set-agents-mode"]')];
    expect(items.map((item) => item.dataset.value)).toEqual(["off", "on"]);
    expect(items[0].classList.contains("is-selected")).toBe(true);
    // The popover carries the worker roster, the readiness line, the
    // tuning/permission door, and the deliberate launch quick action.
    expect(node.querySelector(".composer-menu-list--models")).not.toBeNull();
    expect(node.querySelector(".subagents-readiness")).not.toBeNull();
    expect(node.querySelector('[data-action="swarm-settings"]').textContent).toContain("Workers & permissions");
    expect(node.querySelector('[data-action="arm-swarm-launch"]')).not.toBeNull();
    // An armed (On) state names itself in the summary.
    setAgentsMode("on", "s1");
    renderIdle();
    const on = chat.querySelector(".agents-pill summary");
    expect(on.querySelector(".perm-pill-label").textContent).toBe("Grug swarm on");
    setAgentsMode("off", "s1");
  });

  it("derives On from the server delegation surface without an explicit choice", () => {
    state.grugRosters = { s1: { surface: "on" } };
    expect(getAgentsMode("s1")).toBe("on");
    state.grugRosters = { s1: { surface: "auto" } };
    expect(getAgentsMode("s1")).toBe("off");
  });

  it("renders the deliberate launch with the launch bar and the swarm accent", () => {
    setAgentsMode("on", "s1");
    setSwarmLaunchArmed(true, "s1");
    state.providerConfig.providers = [
      { agent_id: "big", display_name: "Big", role: "big", max_iterations: 4 },
      { agent_id: "w1", display_name: "W1", role: "small", max_iterations: 2 },
    ];
    state.workspaceGit = { sessionId: "s1", isRepo: true, checked: true };
    renderIdle();
    expect(chat.querySelector(".composer--swarm")).not.toBeNull();
    expect(chat.querySelector(".swarm-launch-bar").textContent).toContain("Swarm ready");
    expect(chat.querySelector(".composer-input-row textarea").placeholder).toContain("Swarm goal");
    expect(chat.querySelector('button[type="submit"]').textContent).toContain("Launch swarm");
    // Disarming returns the calm composer and a plain Send.
    setSwarmLaunchArmed(false, "s1");
    renderIdle();
    expect(chat.querySelector(".composer--swarm")).toBeNull();
    expect(chat.querySelector('button[type="submit"]').textContent).toBe("Send");
    setAgentsMode("off", "s1");
  });
});

describe("no idle mode row", () => {
  it("exists at any level — the segmented control is gone", () => {
    renderIdle();
    expect(chat.querySelector(".composer-mode-row")).toBeNull();
    expect(chat.querySelector('[data-action="set-chat-mode"]')).toBeNull();
    expect(chat.querySelector('[data-action="set-auto-mode"]')).toBeNull();
    expect(chat.querySelector('[data-action="set-swarm-mode"]')).toBeNull();
  });
});
