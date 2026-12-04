// Composer pill menus light-dismiss: the model / thinking / permission
// popovers are native <details>, which never closes itself — a selection used
// to leave it hanging over the transcript, and clicking anywhere else did
// nothing. These tests drive the real document-level listeners registered by
// actions.js against a rendered chat pane.

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat, invokeMock } from "../test/_harness.js";
import { renderChat } from "./chat.js";
import { closeModal } from "./_internal.js";
import "../actions.js";

function composerMenus() {
  state.sessions = [{ session_id: "s1", title: "T" }];
  state.selectedSessionId = "s1";
  state.streaming = null;
  state.history = [];
  state.attachments = [];
  state.messageQueue = {};
  state.drafts = {};
  state.editingMessageIndex = null;
  state.error = null;
  state.lastRun = null;
  state.oxloop = null;
  state.todos = [];
  state.objective = null;
  state.composerMode = { s1: "chat" };
  state.providerConfig = {
    connections: [],
    providers: [
      {
        agent_id: "a",
        display_name: "A",
        role: "big",
        thinking_control: "effort",
        thinking_levels: ["off", "minimal", "low", "medium", "high"],
      },
    ],
  };
  state.reasoningOverrides = {};
  state.approvalPolicies = {};
  state.fullAccess = {};
  renderChat();
  return {
    model: chat.querySelector("details.model-picker"),
    thinking: chat.querySelector("details.thinking-picker"),
    perm: chat.querySelector("details.perm-pill"),
  };
}

function click(el) {
  el.dispatchEvent(new MouseEvent("click", { bubbles: true, button: 0 }));
}

beforeEach(() => {
  invokeMock.mockReset();
  document.querySelectorAll("details.composer-menu").forEach((d) => (d.open = false));
  // The light-dismiss listeners are modal-aware, so a modal a previous case
  // opened would silently make the NEXT case's dismissal assertions pass a
  // stale open menu. Drain any return layers before every case.
  const dialog = document.querySelector("#modal[open]");
  for (let i = 0; i < 8 && dialog?.open; i++) closeModal();
});

describe("composer menu dismissal", () => {
  it("closes the model picker when an item is selected", () => {
    const { model } = composerMenus();
    model.open = true;
    click(model.querySelector('[data-action="composer-select-agent"][data-agent="a"]'));
    expect(model.open).toBe(false);
  });

  it("closes the model picker when the connections & models exit is taken", () => {
    // The exit leaves the list for another surface, so its popover must not
    // survive the click and float over whatever opens next.
    const { model } = composerMenus();
    model.open = true;
    const exit = model.querySelector('[data-action="providers"]');
    expect(exit).not.toBeNull();
    click(exit);
    expect(model.open).toBe(false);
  });

  it("closes the thinking picker when a level is selected", () => {
    invokeMock.mockResolvedValue(JSON.stringify({ session_id: "s1", reasoning_effort: "high", previous: null }));
    const { thinking } = composerMenus();
    thinking.open = true;
    click(thinking.querySelector('[data-action="set-reasoning-effort"][data-value="high"]'));
    expect(thinking.open).toBe(false);
  });

  it("closes the permission pill when a policy is selected", () => {
    invokeMock.mockResolvedValue(JSON.stringify({ session_id: "s1", approval_policy: "workspace", previous: null }));
    const { perm } = composerMenus();
    perm.open = true;
    click(perm.querySelector('[data-action="set-approval-policy-pill"][data-policy="workspace"]'));
    expect(perm.open).toBe(false);
  });

  it("closes an open menu when the click lands elsewhere in the app", () => {
    const { model } = composerMenus();
    model.open = true;
    click(chat.querySelector(".composer-mode-row") ?? chat);
    expect(model.open).toBe(false);
  });

  it("closes every open pill menu when the click lands outside all of them", () => {
    const { model, thinking, perm } = composerMenus();
    model.open = true;
    thinking.open = true;
    perm.open = true;
    click(chat);
    expect(model.open).toBe(false);
    expect(thinking.open).toBe(false);
    expect(perm.open).toBe(false);
  });

  it("keeps the popover open for clicks inside it that change nothing (filter input)", () => {
    const { model } = composerMenus();
    model.open = true;
    click(model.querySelector(".composer-menu-filter"));
    expect(model.open).toBe(true);
  });

  it("opening one pill closes the one already open (its summary click is the outside click)", () => {
    const { model, thinking } = composerMenus();
    thinking.open = true;
    // happy-dom applies the native details toggle for summary clicks.
    click(model.querySelector("summary"));
    expect(model.open).toBe(true);
    expect(thinking.open).toBe(false);
  });

  it("keeps the Autonomous pill's popover open for its inline controls (the switch)", () => {
    composerMenus();
    state.autonomousModes = { s1: { value: true } };
    state.failoverRosters = { s1: { value: [] } };
    renderChat();
    const pill = chat.querySelector("details.autonomous-pill");
    pill.open = true; // hold/right-click opened it (lib/press-hold.js)
    invokeMock.mockResolvedValue(JSON.stringify({ session_id: "s1", autonomous: false, previous: true }));
    click(pill.querySelector('.composer-menu-popover [data-action="set-autonomous"]'));
    expect(pill.open).toBe(true);
  });

  it("closes the overflow popover when a navigation item is taken (Prompt drafts)", () => {
    composerMenus();
    const overflow = chat.querySelector("details.composer-overflow");
    overflow.open = true;
    click(overflow.querySelector('[data-action="prompt-drafts"]'));
    expect(overflow.open).toBe(false);
  });
});
