// Tests for focusComposerIfIdle — the boot focus step that lands keyboard
// users on the primary input (the composer draft) instead of the document
// body. Verified live before this fix: after cold boot activeElement stayed on
// <body>, so a keyboard user had to Tab through the whole sidebar before they
// could type. The session-switch and router/swarm-launch paths already focus
// the draft; boot is the one path that never did.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, chat, modal, invokeMock } from "./test/_harness.js";
import { renderChat, focusComposerIfIdle } from "./render/chat.js";
import { showModal, closeModal } from "./render.js";

beforeEach(() => {
  invokeMock.mockReset();
  state.sessions = [{ session_id: "s1", title: "T", updated_at: "2026-06-20T01:00:00Z", message_count: 0 }];
  state.selectedSessionId = "s1";
  state.providerConfig = { providers: [] };
  state.info = { model: "local" };
  state.streaming = null;
  state.history = [];
  state.attachments = [];
  state.messageQueue = {};
  state.drafts = {};
  state.editingMessageIndex = null;
  state.error = null;
  state.lastRun = null;
  state.swarm = null;
  state.router = null;
  state.oxloop = null;
  state.todos = [];
  state.objective = null;
  state.fleet = { selected_agent_id: null };
  document.querySelector("#modal").close();
  document.querySelector("#modalContent").innerHTML = "";
});

function draft() {
  return document.querySelector('textarea[data-input="draft"]');
}

describe("focusComposerIfIdle", () => {
  it("focuses the enabled composer when focus is idle on <body>", () => {
    renderChat();
    document.body.focus();
    expect(focusComposerIfIdle()).toBe(true);
    expect(document.activeElement).toBe(draft());
  });

  it("does not steal focus when an element is already focused", () => {
    renderChat();
    const ta = draft();
    ta.focus();
    expect(focusComposerIfIdle()).toBe(false);
    expect(document.activeElement).toBe(ta);
  });

  it("does not steal focus from an open modal (e.g. onboarding)", () => {
    renderChat();
    showModal("<p>welcome</p>");
    expect(modal.open).toBe(true);
    expect(focusComposerIfIdle()).toBe(false);
    closeModal();
  });

  it("skips a disabled composer", () => {
    renderChat();
    draft().disabled = true;
    document.body.focus();
    expect(focusComposerIfIdle()).toBe(false);
    expect(document.activeElement).not.toBe(draft());
  });

  it("no-ops when the composer is not in the DOM", () => {
    document.body.focus();
    expect(focusComposerIfIdle()).toBe(false);
  });
});
