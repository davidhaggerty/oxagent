// The approval floater's keyboard arrival (F-DEL-36): a run halted on the
// operator's decision gets the focus convention the modals already have
// (modal-first-focus.test.js) — seat the first focusable of the first card
// when the approval set first paints, never yank a caret mid-draft, one
// seat per approval set (the composer subtree re-patches on every streaming
// token), and hand focus back to the draft when the stack resolves under
// it. Driven through the real renderChat() so the pre-patch snapshot and
// the post-patch seat are exercised as wired, not as units.

import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { state, chat } from "./_harness.js";
import { renderChat } from "../render.js";

function pendingApproval(overrides = {}) {
  return {
    approvalId: "ap-seed",
    toolCallId: "tc-seed",
    toolName: "process_exec",
    preview: "npm test",
    ...overrides,
  };
}

function arrive(approval) {
  state.streaming = { sessionId: "s1", pendingApproval: approval };
  renderChat();
}

function resolveOptimistically() {
  // The resolve-oxloop handler's optimistic clear, then its synchronous
  // renderChat() — the exact sequence the operator's click produces.
  state.streaming = { sessionId: "s1", pendingApproval: null };
  renderChat();
}

const draft = () => chat.querySelector('textarea[data-input="draft"]');
const stack = () => chat.querySelector(".approval-floater-stack");

describe("the approval floater's keyboard arrival", () => {
  beforeEach(() => {
    // Focus is module-scoped state that survives renders: start each test
    // with no focus so the arrival's seat target is deterministic.
    document.activeElement?.blur?.();
    state.sessions = [{ session_id: "s1", title: "Approval Thread", message_count: 0 }];
    state.selectedSessionId = "s1";
    state.centerTab = "chat";
    state.viewMode = "chat";
    state.error = null;
    state.info = { model: "gpt-4o" };
    state.fleet = { agents: [{ agent_id: "gpt-4o", display_name: "GPT-4o", healthy: true }] };
    state.providerConfig = { providers: [] };
    state.menuOpen = false;
    state.attachments = [];
    state.pendingMessage = null;
    state.sendingSessionId = null;
    state.history = [];
    state.oxloop = null;
    state.streaming = null;
    renderChat();
  });

  afterEach(() => {
    // Resolve anything left pending so the module's seated key resets
    // through the same path production uses.
    state.streaming = null;
    renderChat();
  });

  it("seats the first focusable of the first card when an approval arrives", () => {
    arrive(pendingApproval());
    const approve = stack().querySelector('button.primary[data-action="resolve-oxloop"]');
    expect(approve).not.toBeNull();
    expect(document.activeElement).toBe(approve);
  });

  it("never yanks a caret mid-draft — the operator typing keeps the textarea", () => {
    draft().focus();
    expect(document.activeElement).toBe(draft());
    arrive(pendingApproval({ approvalId: "ap-caret" }));
    expect(document.activeElement).toBe(draft());
  });

  it("seats once per approval set — a token re-patch cannot steal focus back", () => {
    arrive(pendingApproval({ approvalId: "ap-once" }));
    const approve = stack().querySelector('button.primary[data-action="resolve-oxloop"]');
    expect(document.activeElement).toBe(approve);
    // The operator clicks into the draft to type a follow-up; the next
    // streaming-token re-render of the same approval must not re-seat.
    draft().focus();
    renderChat();
    expect(document.activeElement).toBe(draft());
  });

  it("hands focus back to the draft when the approval resolves under it", () => {
    arrive(pendingApproval({ approvalId: "ap-restore" }));
    expect(document.activeElement).toBe(
      stack().querySelector('button.primary[data-action="resolve-oxloop"]')
    );
    resolveOptimistically();
    expect(stack()).toBeNull();
    expect(document.activeElement).toBe(draft());
  });

  it("never touches focus a resolution did not hold — focus outside the chat keeps it", () => {
    arrive(pendingApproval({ approvalId: "ap-nosteal" }));
    // A control the patch never rewrites (outside the chat workspace): the
    // resolution must leave its focus exactly where the operator put it.
    const probe = document.createElement("button");
    probe.textContent = "probe";
    document.body.appendChild(probe);
    try {
      probe.focus();
      expect(document.activeElement).toBe(probe);
      resolveOptimistically();
      expect(stack()).toBeNull();
      expect(document.activeElement).toBe(probe);
      // …and the draft was not force-focused under the operator.
      expect(document.activeElement).not.toBe(draft());
    } finally {
      probe.remove();
    }
  });

  it("a second, distinct approval set seats again (the key is per set)", () => {
    arrive(pendingApproval({ approvalId: "ap-first" }));
    const firstApprove = stack().querySelector('button.primary[data-action="resolve-oxloop"]');
    expect(document.activeElement).toBe(firstApprove);
    // A new approval id (the next one the run raises) — seat on its card.
    arrive(pendingApproval({ approvalId: "ap-second" }));
    const secondApprove = stack().querySelector('button.primary[data-action="resolve-oxloop"]');
    expect(secondApprove).not.toBe(firstApprove);
    expect(document.activeElement).toBe(secondApprove);
  });

  it("seats on the decision itself, never on the stack's fold bar", () => {
    // A question card carries the fold bar above it, and the bar is the first
    // focusable in the stack. Seating there would drop the caret on "Minimize"
    // the instant a run halted on a question — the decision is what arrived.
    arrive(
      pendingApproval({
        approvalId: "ap-question",
        toolName: "question",
        reason: "Which renderer?",
        argumentsJson: JSON.stringify({
          question: "Which renderer?",
          options: [{ label: "Tile" }],
          multi_select: false,
        }),
      })
    );
    const firstOption = stack().querySelector('.approval-floater button[data-action="resolve-oxloop"]');
    expect(firstOption).not.toBeNull();
    expect(document.activeElement).toBe(firstOption);
    expect(document.activeElement).not.toBe(stack().querySelector(".approval-floater-stack-bar"));
  });
});
