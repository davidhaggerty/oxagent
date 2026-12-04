// The approval stack's fold. The stack overlays the transcript by design —
// pinned above the composer, pushing no layout — and a question card (or a batch
// of them) can fill most of the viewport, so a pending decision had no way out
// of the way: the operator who wanted to re-read the code the question was about
// could not, and answering was the only move. These pin the way out.
//
// Two things the fold must not cost. What the operator had already typed — the
// cards stay in the markup, taken off the plane by CSS, so a half-typed answer
// and a pressed multi-select pick come back intact. And a fresh decision
// arriving behind a fold — a new approval id re-opens the stack, because an ask
// the operator never saw must never wait on an answer.

import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { state, chat, parse } from "../test/_harness.js";
import { renderChat } from "../render.js";
import { approvalFloater, toggleApprovalStackFold } from "./chat.js";

const question = (approvalId, overrides = {}) => ({
  approvalId,
  toolCallId: `tc-${approvalId}`,
  toolName: "question",
  preview: "Which renderer?",
  reason: "Which renderer?",
  argumentsJson: JSON.stringify({
    question: "Which renderer?",
    options: [{ label: "Tile", description: "keep the tiles" }],
    multi_select: false,
  }),
  ...overrides,
});

const command = (approvalId) => ({
  approvalId,
  toolCallId: `tc-${approvalId}`,
  toolName: "process_exec",
  preview: "cargo check",
});

/// One approval batch on the viewed session — the live-stream shape
/// approvalsForSession() reads.
function batch(...approvals) {
  state.streaming = {
    sessionId: "s1",
    pendingApprovals: approvals,
    pendingApproval: approvals[0] ?? null,
  };
}

const stack = () => parse(approvalFloater()).querySelector(".approval-floater-stack");
const bar = () => parse(approvalFloater()).querySelector(".approval-floater-stack-bar");
const FOLDED = "approval-floater-stack--folded";

beforeEach(() => {
  state.selectedSessionId = "s1";
  state.sessions = [{ session_id: "s1", title: "Test" }];
  state.streaming = null;
});

afterEach(() => {
  // The fold is module-local, keyed per batch: leave it unfolded so a leftover
  // cannot open another file's first render folded.
  if (approvalFloater().includes(FOLDED)) toggleApprovalStackFold();
});

describe("where the fold bar appears", () => {
  it("offers a way out on a question card", () => {
    batch(question("q1"));
    const control = bar();
    expect(control).not.toBeNull();
    expect(control.dataset.action).toBe("toggle-approval-fold");
    expect(control.getAttribute("aria-expanded")).toBe("true");
    expect(control.textContent).toContain("1 decision waiting");
  });

  it("offers it on a batch — the stack is what covers the transcript", () => {
    batch(command("c1"), command("c2"));
    expect(bar()).not.toBeNull();
    expect(bar().textContent).toContain("2 decisions waiting");
  });

  it("offers it on a file write, whose diff can be as tall as a question", () => {
    batch({
      approvalId: "w1",
      toolCallId: "tc-w1",
      toolName: "workspace_patch",
      preview: "create hello.txt",
      argumentsJson: JSON.stringify({
        operations: [{ mode: "create", path: "hello.txt", content: "hi" }],
      }),
    });
    expect(bar()).not.toBeNull();
  });

  it("leaves a lone one-line command approval alone — there is nothing to uncover", () => {
    batch(command("c1"));
    expect(bar()).toBeNull();
    // …and the card it does render is untouched.
    expect([...parse(approvalFloater()).querySelectorAll(".approval-floater")]).toHaveLength(1);
  });
});

describe("folding", () => {
  it("uncovers the transcript and keeps the cards in the markup", () => {
    batch(question("q1"));
    expect(stack().classList.contains(FOLDED)).toBe(false);
    toggleApprovalStackFold();
    const folded = stack();
    expect(folded.classList.contains(FOLDED)).toBe(true);
    // The cards stay in the DOM: CSS takes them off the plane, so the answer
    // input the operator was part-way through is still there to come back to.
    expect([...folded.querySelectorAll(".approval-floater")]).toHaveLength(1);
    expect(folded.querySelector("[data-question-answer]")).not.toBeNull();
  });

  it("still says what is waiting, and how to get back", () => {
    batch(question("q1"));
    toggleApprovalStackFold();
    const control = bar();
    expect(control.getAttribute("aria-expanded")).toBe("false");
    expect(control.getAttribute("aria-label")).toContain("Expand");
    expect(control.textContent).toContain("1 decision waiting");
  });

  it("expands again on the next toggle", () => {
    batch(question("q1"));
    toggleApprovalStackFold();
    expect(approvalFloater()).toContain(FOLDED);
    toggleApprovalStackFold();
    expect(approvalFloater()).not.toContain(FOLDED);
  });
});

describe("what re-opens a folded stack", () => {
  it("a new decision does — an unseen ask must not wait on an answer", () => {
    batch(question("q1"));
    toggleApprovalStackFold();
    expect(approvalFloater()).toContain(FOLDED);
    batch(question("q1"), question("q2"));
    expect(approvalFloater()).not.toContain(FOLDED);
  });

  it("a card gaining detail does not — the batch is the identity, not the payload", () => {
    batch(question("q1"));
    toggleApprovalStackFold();
    batch(question("q1", { preview: "Which renderer? (arguments arrived a beat later)" }));
    expect(approvalFloater()).toContain(FOLDED);
  });

  it("a card resolving does, because the batch it was folded on is gone", () => {
    batch(question("q1"), question("q2"));
    toggleApprovalStackFold();
    batch(question("q2"));
    expect(approvalFloater()).not.toContain(FOLDED);
  });
});

describe("the click path", () => {
  // The delegated handler: fold, then repaint the pane the stack lives in. A
  // handler that folded without repainting would leave the button looking dead
  // — the exact "nothing I do gets it out of the way" failure this surface
  // exists to remove. Driven through renderChat() so the patch is exercised as
  // wired, not as a unit.
  beforeEach(() => {
    document.activeElement?.blur?.();
    state.sessions = [{ session_id: "s1", title: "Test", message_count: 0 }];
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
    batch(question("q-fold"));
    renderChat();
  });

  it("folds the stack and repaints it, then expands it again", async () => {
    const { clicks } = await import("../actions/sessions.js");
    const stackEl = () => chat.querySelector(".approval-floater-stack");
    const barEl = () => stackEl().querySelector(".approval-floater-stack-bar");
    expect(stackEl().classList.contains(FOLDED)).toBe(false);
    // The seat put the caret on the card's first control, as it does for any
    // arriving decision.
    expect(document.activeElement).not.toBe(barEl());
    clicks["toggle-approval-fold"]();
    expect(stackEl().classList.contains(FOLDED)).toBe(true);
    // The fold took the cards off the plane, so the caret cannot stay on one —
    // it moves to the control the operator just used.
    expect(document.activeElement).toBe(barEl());
    clicks["toggle-approval-fold"]();
    expect(stackEl().classList.contains(FOLDED)).toBe(false);
    // Expanding leaves the caret on that same control: the operator's own
    // position inside the stack is never moved out from under them.
    expect(document.activeElement).toBe(barEl());
  });
});
