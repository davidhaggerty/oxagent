// The composer's ONE action pill (Send / Stop) must flip its state as the
// operator types — but WITHOUT a full re-render per keystroke (that would
// reflow the transcript and replace the focused textarea, yanking the caret).
// The draft-input listener updates state.drafts and calls
// syncComposerSendState(), which recomputes the same gates the template uses
// (composerGates) and applies them to the existing DOM in place; the pill's
// Stop↔Send swap is structural, so it costs exactly one render at the
// empty↔non-empty boundary and nothing per keystroke inside a state. These
// tests drive the real listener + DOM.

import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { state, chat, invokeMock } from "./_harness.js";
import { renderChat } from "../render/chat.js";
import { setRenderCallback } from "../state/render-scheduling.js";
import "../actions.js"; // wire the global input listener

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
});

afterEach(() => {
  setRenderCallback(null);
});

function submitButton() {
  return chat.querySelector('form[data-form="send-message"] button[type="submit"]');
}

function type(text) {
  const ta = chat.querySelector('textarea[data-input="draft"]');
  ta.value = text;
  ta.dispatchEvent(new Event("input", { bubbles: true }));
}

// The mid-run pill's advice bubble, named once. It carries the behavior a plain
// press takes (Settings → Advanced picks the default) plus the one gesture that
// reaches the other, and the pill wears it as its aria-describedby.
const INTERRUPT_ADVICE =
  "Click: interrupt and send now · Hold: queue until this run finishes";
const QUEUE_ADVICE =
  "Click: queue until this run finishes · Hold: interrupt and send now";

function adviceFor(send) {
  const id = send.getAttribute("aria-describedby");
  return chat.querySelector(`#${id}`)?.textContent ?? null;
}

describe("composer send state syncs on typing", () => {
  it("enables the Send button as soon as the draft is non-empty", () => {
    renderChat();
    expect(submitButton().disabled).toBe(true);
    type("Hello");
    expect(submitButton().disabled).toBe(false);
  });

  it("re-disables the Send button when the draft is cleared", () => {
    renderChat();
    type("Hello");
    expect(submitButton().disabled).toBe(false);
    type("");
    expect(submitButton().disabled).toBe(true);
  });

  it("syncs without scheduling a full re-render (caret + transcript safe)", () => {
    let renders = 0;
    setRenderCallback(() => renders++);
    renderChat();
    const ta = chat.querySelector('textarea[data-input="draft"]');
    type("Hello");
    expect(submitButton().disabled).toBe(false);
    expect(renders).toBe(0);
    // The textarea node itself was never touched — its value and identity
    // survive, so focus + caret are intact.
    expect(chat.querySelector('textarea[data-input="draft"]')).toBe(ta);
    expect(ta.value).toBe("Hello");
  });

  it("mid-run the pill is Stop with an empty draft and Send once words land", () => {
    state.streaming = { sessionId: "s1", status: "streaming", content: "x", lastMessage: {} };
    renderChat();
    // Empty box mid-run: Stop only — no Send, no raw submit.
    expect(submitButton()).toBeNull();
    expect(chat.querySelector('[data-action="stop-stream"]')).not.toBeNull();
    // First keystroke crosses the boundary: the pill swaps to the interrupt
    // Send and the stop action is gone (one pill carries the state).
    setRenderCallback(() => renderChat());
    type("Follow-up");
    expect(chat.querySelector('[data-action="busy-send"]')).not.toBeNull();
    expect(chat.querySelector('[data-action="stop-stream"]')).toBeNull();
    expect(chat.querySelector(".steer-btn")).toBeNull();
    // Clearing the box swaps back to Stop.
    type("");
    expect(chat.querySelector('[data-action="stop-stream"]')).not.toBeNull();
    expect(chat.querySelector('[data-action="busy-send"]')).toBeNull();
  });

  it("the mid-run Send names its behavior (the stored default) in its advice", () => {
    state.streaming = { sessionId: "s1", status: "streaming", content: "x", lastMessage: {} };
    type("look at the failing test");
    renderChat();
    const send = chat.querySelector('[data-action="busy-send"]');
    expect(adviceFor(send)).toBe(INTERRUPT_ADVICE);
  });

  it("with Queue stored as the default, the advice names the queue and offers the interrupt", () => {
    state.sendWhileRunning = "queue";
    state.streaming = { sessionId: "s1", status: "streaming", content: "x", lastMessage: {} };
    type("send this when you're done");
    renderChat();
    const send = chat.querySelector('[data-action="busy-send"]');
    // Same one pill, same label: only the meaning moves, so the tooltip
    // carries it — the label alone cannot imply an interrupt.
    expect(send.textContent).toContain("Send");
    expect(adviceFor(send)).toBe(QUEUE_ADVICE);
    state.sendWhileRunning = "interrupt";
  });

  it("keeps the Send button gated on the live draft after a render", () => {
    // A re-render (e.g. a run finishing) must still compute the gate from
    // the persisted draft — template and sync share composerGates.
    type("Hello");
    renderChat();
    expect(submitButton().disabled).toBe(false);
  });
});

describe("composer during a gateway-driven run (state.oxloop)", () => {
  it("keeps the draft live; the pill is Stop empty and Send with words", () => {
    state.oxloop = { run_id: "r1" };
    renderChat();
    const ta = chat.querySelector('textarea[data-input="draft"]');
    expect(ta.disabled).toBe(false);
    // Empty box: the pill is Stop (cancel-active-run), never a submit.
    expect(submitButton()).toBeNull();
    expect(chat.querySelector('[data-action="cancel-active-run"]')).not.toBeNull();
    expect(chat.querySelector('[data-action="busy-send"]')).toBeNull();
    // Words: the one pill flips to the interrupt Send; the stop action is
    // gone with it.
    setRenderCallback(() => renderChat());
    type("stop and send this");
    const send = chat.querySelector('[data-action="busy-send"]');
    expect(send).not.toBeNull();
    expect(send.textContent).toContain("Send");
    expect(chat.querySelector('[data-action="cancel-active-run"]')).toBeNull();
    expect(chat.querySelector("[data-action='steer-active-run']")).toBeNull();
  });

  it("names the effect on the mid-run Send's advice bubble", () => {
    state.oxloop = { run_id: "r1" };
    type("stop and send this");
    renderChat();
    const send = chat.querySelector('[data-action="busy-send"]');
    expect(send).not.toBeNull();
    expect(adviceFor(send)).toBe(INTERRUPT_ADVICE);
  });

  it("arms the hold gesture: the pill carries data-hold-action, and a hold routes the OTHER behavior", async () => {
    // The hold is the per-send override: the stored default (interrupt) still
    // owns a plain press, while a completed hold announces `busy-send` through
    // press-hold.js, and this dispatch runs it as a queue — no cancel, the
    // words waiting for the run's terminal drain.
    invokeMock.mockResolvedValue(JSON.stringify({}));
    state.oxloop = { run_id: "r1" };
    type("send this when you finish");
    renderChat();
    const send = chat.querySelector('[data-action="busy-send"]');
    expect(send.dataset.holdAction).toBe("busy-send");
    send.dispatchEvent(new CustomEvent("hold-action", { bubbles: true, detail: { action: "busy-send" } }));
    await Promise.resolve();
    expect(state.messageQueue.s1).toHaveLength(1);
    expect(state.messageQueue.s1[0].message).toBe("send this when you finish");
    expect(invokeMock.mock.calls.some(([, args]) => String(args?.path || "").endsWith("/oxloop/cancel"))).toBe(false);
  });

  it("swaps the pill with one render at the boundary, then gates in place", () => {
    // The Stop↔Send swap is structural, so the empty→words crossing costs
    // exactly one render; typing INSIDE a state re-gates the existing node
    // in place (same node identity, zero renders) — the caret contract.
    state.oxloop = { run_id: "r1" };
    renderChat();
    const ta = chat.querySelector('textarea[data-input="draft"]');
    expect(chat.querySelector('[data-action="cancel-active-run"]')).not.toBeNull();

    let renders = 0;
    setRenderCallback(() => {
      renders++;
      renderChat();
    });
    type("queue this for later");
    // One render: the structural swap. The new Send node is live-armed.
    expect(renders).toBe(1);
    const send = chat.querySelector('[data-action="busy-send"]');
    expect(send).not.toBeNull();
    expect(send.disabled).toBe(false);
    expect(chat.querySelector('textarea[data-input="draft"]')).toBe(ta);

    // Typing inside the words state: zero renders, same node, gate in place.
    type("queue this for later, edited");
    expect(renders).toBe(1);
    expect(chat.querySelector('[data-action="busy-send"]')).toBe(send);
    expect(send.disabled).toBe(false);

    // Emptying crosses back: one render, the pill is Stop again.
    type("");
    expect(renders).toBe(2);
    expect(chat.querySelector('[data-action="cancel-active-run"]')).not.toBeNull();
    expect(chat.querySelector('[data-action="busy-send"]')).toBeNull();
  });

  it("arms the interrupt Send even when attachments are staged", () => {
    // Send arms on the draft alone — staged attachments ride the queue with
    // the words (the dispatch's business), never the button's gate.
    state.oxloop = { run_id: "r1" };
    renderChat();
    state.attachments.push("docs/plan.md");
    setRenderCallback(() => renderChat());
    type("queue this with the file");
    expect(chat.querySelector('[data-action="busy-send"]')).not.toBeNull();
  });
});

describe("a mid-run Send carries one behavior — the stored default", () => {
  it("keeps Stop a pure cancel in its own state and Send the interrupt", () => {
    state.oxloop = { run_id: "r1" };
    type("stop and do this instead");
    renderChat();
    const send = chat.querySelector('[data-action="busy-send"]');
    expect(send).not.toBeNull();
    expect(adviceFor(send)).toBe(INTERRUPT_ADVICE);
    // With words in the box the pill IS the interrupt — no Stop sibling, and
    // nothing flips identity under the cursor mid-typing.
    expect(chat.querySelector('[data-action="cancel-active-run"]')).toBeNull();
    expect(chat.querySelector('[data-action="interrupt-active-run"]')).toBeNull();
  });

  it("keeps plain Stop when the mid-run draft is empty", () => {
    state.oxloop = { run_id: "r1" };
    renderChat();
    const stop = chat.querySelector('[data-action="cancel-active-run"]');
    expect(stop).not.toBeNull();
    expect(stop.textContent).toContain("Stop");
  });

  it("the queued draft's chip names its effect, not a position", () => {
    // One queued draft, and its chip names what it will do — a position
    // ("#2") says nothing about the effect.
    state.streaming = { sessionId: "s1", status: "streaming", content: "x", lastMessage: {} };
    state.messageQueue = {
      s1: [{ id: "q1", message: "wait your turn", attachments: [], kind: "queued" }],
    };
    renderChat();
    const chip = chat.querySelector(".queued-chip");
    expect(chip).not.toBeNull();
    expect(chip.textContent).toContain("Queued — runs next turn");
    expect(chat.querySelector(".message-queue")).toBeNull();
  });
});
