// Tests for the Goal composer pill (render/goal-mode.js) — the goal-mode
// presence beside Plan/Subagents/Bench. The pill is a state indicator, not a
// toggle: it renders only while a live goal (active/paused/budget-limited)
// belongs to the selected session, its click rides the existing
// `goal-overlay-toggle` action (which opens the Progress HUD), and its
// tooltip names the tool-surface contract (the todo checklist tool rides
// every session's wire, goal or not).

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import { renderChat } from "../render.js";
import { goalModeToggle } from "./goal-mode.js";

function goalRow(overrides = {}) {
  return {
    session_id: "s1",
    objective: "impl goal mode",
    status: "active",
    ...overrides,
  };
}

beforeEach(() => {
  state.selectedSessionId = "s1";
  state.sessions = [{ session_id: "s1", title: "Test" }];
  state.composingSlashCommand = {};
  state.drafts = {};
  state.editingMessageIndex = null;
  state.streaming = null;
  state.oxloop = null;
  state.history = [];
  state.attachments = [];
  state.objective = null;
  state.todos = [];
  state.goal = null;
  setHudOpen(false);
});

// The pill is a launcher for the Progress HUD, so its aria-expanded reads that
// window's own open state.
function setHudOpen(open) {
  state.floatWindows.progress = { open, pinned: false, minimized: false, x: null, y: null, w: 320, h: 380, z: 0 };
}

describe("Goal composer pill", () => {
  it("renders nothing without a goal", () => {
    expect(goalModeToggle("s1")).toBe("");
    renderChat();
    expect(document.querySelector(".composer-footer .goal-mode-toggle")).toBeNull();
  });

  it("renders active for a live goal, naming the checklist tool's wire contract", () => {
    state.goal = { sessionId: "s1", ...goalRow() };
    renderChat();
    const pill = document.querySelector(".composer-footer .goal-mode-toggle");
    expect(pill).toBeTruthy();
    expect(pill.classList.contains("is-active")).toBe(true);
    expect(pill.textContent.trim()).toBe("Goal");
    // The click target is the overlay's own expand/collapse action.
    expect(pill.dataset.action).toBe("goal-overlay-toggle");
    // The tooltip states the tool-surface contract: todo is core, not
    // goal-mode-admitted.
    expect(pill.title).toContain("`todo`");
    expect(pill.title).toContain("goal or not");
    expect(pill.title).not.toContain("admits");
    expect(pill.title).not.toContain("update_plan");
  });

  it("aria-expanded tracks the Progress HUD window's open state", () => {
    state.goal = { sessionId: "s1", ...goalRow() };
    setHudOpen(true);
    renderChat();
    expect(document.querySelector(".goal-mode-toggle").getAttribute("aria-expanded")).toBe("true");
    setHudOpen(false);
    renderChat();
    expect(document.querySelector(".goal-mode-toggle").getAttribute("aria-expanded")).toBe("false");
  });

  it("stays for paused and budget-limited goals, hides for complete", () => {
    state.goal = { sessionId: "s1", ...goalRow({ status: "paused" }) };
    renderChat();
    expect(document.querySelector(".goal-mode-toggle")).toBeTruthy();

    state.goal = { sessionId: "s1", ...goalRow({ status: "budget_limited" }) };
    renderChat();
    expect(document.querySelector(".goal-mode-toggle")).toBeTruthy();

    state.goal = { sessionId: "s1", ...goalRow({ status: "complete" }) };
    renderChat();
    expect(document.querySelector(".goal-mode-toggle")).toBeNull();
  });

  it("never renders another session's goal (stale-row scoping)", () => {
    state.goal = { sessionId: "s2", ...goalRow() };
    expect(goalModeToggle("s1")).toBe("");
    renderChat();
    expect(document.querySelector(".composer-footer .goal-mode-toggle")).toBeNull();
  });

  it("renders nothing with no session selected", () => {
    state.selectedSessionId = null;
    state.goal = { sessionId: "s1", ...goalRow() };
    expect(goalModeToggle()).toBe("");
  });
});
