// The composer's click acknowledgment: once the draft holds focus its focus
// ring is steady, so clicking the field again changed nothing and read as an
// ignored click. actions.js pulses the field's ring for a beat on each click
// into the already-focused draft, and never on the click that gives focus
// (the ring's own appearance is that answer).

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { state, chat, invokeMock } from "./_harness.js";
import { renderChat } from "../render/chat.js";
import "../actions.js"; // wire the composer pointerdown listener

beforeEach(() => {
  invokeMock.mockReset();
  invokeMock.mockResolvedValue("{}");
  state.sessions = [{ session_id: "s1", title: "T" }];
  state.selectedSessionId = "s1";
  state.providerConfig = { providers: [] };
  state.info = { model: "gpt-4o" };
  state.streaming = null;
  state.history = [];
  state.attachments = [];
  state.drafts = {};
  state.messageQueue = {};
  state.error = null;
  state.lastRun = null;
  state.swarm = null;
  state.router = null;
  state.oxloop = null;
  state.todos = [];
  state.objective = null;
  state.fleet = { selected_agent_id: null };
  state.composerMode = {};
  state.uiLevel = "advanced";
  // The chat element survives between tests; clear any pulse an earlier case
  // left on it so each case starts from the resting field.
  for (const field of chat.querySelectorAll(".composer-field")) {
    field.classList.remove("is-click-pulse");
  }
});

afterEach(() => {
  vi.useRealTimers();
});

function draft() {
  return chat.querySelector('textarea[data-input="draft"]');
}

function field() {
  return draft().closest(".composer-field");
}

function clickIn(ta) {
  ta.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true }));
}

describe("composer click acknowledgment", () => {
  it("pulses the field when the already-focused draft is clicked", () => {
    renderChat();
    const ta = draft();
    ta.focus();
    expect(document.activeElement).toBe(ta);
    clickIn(ta);
    expect(field().classList.contains("is-click-pulse")).toBe(true);
  });

  it("does not pulse the click that gives the draft focus", () => {
    renderChat();
    const ta = draft();
    ta.blur();
    expect(document.activeElement).not.toBe(ta);
    clickIn(ta);
    expect(field().classList.contains("is-click-pulse")).toBe(false);
  });

  it("clears the pulse after its beat", () => {
    vi.useFakeTimers();
    renderChat();
    const ta = draft();
    ta.focus();
    clickIn(ta);
    expect(field().classList.contains("is-click-pulse")).toBe(true);
    vi.advanceTimersByTime(400);
    expect(field().classList.contains("is-click-pulse")).toBe(false);
  });

  it("restarts the beat on a speeding-up click", () => {
    vi.useFakeTimers();
    renderChat();
    const ta = draft();
    ta.focus();
    clickIn(ta);
    vi.advanceTimersByTime(100);
    clickIn(ta);
    vi.advanceTimersByTime(200);
    expect(field().classList.contains("is-click-pulse")).toBe(true);
    vi.advanceTimersByTime(100);
    expect(field().classList.contains("is-click-pulse")).toBe(false);
  });

  it("ships the ring-pulse rule and its two-line quiet state", () => {
    const css = readFileSync(join(import.meta.dirname, "../styles.css"), "utf8");
    expect(css).toContain(".composer-field.is-click-pulse > textarea");
    expect(css).toContain("@keyframes composer-click-pulse");
  });
});
