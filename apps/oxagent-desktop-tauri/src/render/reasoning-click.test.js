// The reasoning trace expands from its whole surface, not just the summary
// word: a collapsed trace is one thin row, and the operator's click aimed
// anywhere at it should open it. COLLAPSING is summary-only — reading clicks
// inside the expanded body (caret placement, starting a selection, stray
// clicks mid-read) must never fold the wall of dim text shut, the
// "it minimizes itself while I'm reading" defect. Expanding is reading
// intent: the transcript pin releases (no autoscroll yank away from the row
// they just opened) and the ↓ jump-latest pill surfaces as the way back
// down. These tests drive the real document-level listener registered by
// actions.js against a rendered transcript bubble.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, chat } from "../test/_harness.js";
import { renderChat, transcriptPin } from "./chat.js";
import "../actions.js";

function traceInBubble() {
  state.sessions = [{ session_id: "s1", title: "T" }];
  state.selectedSessionId = "s1";
  state.streaming = null;
  state.history = [
    {
      role: "assistant",
      content: "Answer.",
      reasoning_content: "Step by step reasoning text.",
      reasoning_ms: 5_000,
    },
  ];
  state.attachments = [];
  state.messageQueue = {};
  state.drafts = {};
  state.editingMessageIndex = null;
  state.error = null;
  state.lastRun = null;
  state.oxloop = null;
  state.todos = [];
  state.objective = null;
  renderChat();
  return chat.querySelector("details.reasoning-trace");
}

beforeEach(() => {
  vi.spyOn(window, "getSelection").mockReturnValue({ isCollapsed: true });
  transcriptPin.rePin("reset");
});

describe("reasoning trace click-anywhere EXPAND", () => {
  it("expands a collapsed trace when its row is clicked off the summary word", () => {
    const trace = traceInBubble();
    trace.open = false;
    trace.dispatchEvent(new MouseEvent("click", { bubbles: true, button: 0 }));
    expect(trace.open).toBe(true);
  });

  it("does not double-toggle a summary click (the native toggle owns it)", () => {
    const trace = traceInBubble();
    trace.open = false;
    // happy-dom applies the native details toggle for summary clicks; the
    // handler must stay out of the way so the net result is one flip.
    trace.querySelector("summary").dispatchEvent(
      new MouseEvent("click", { bubbles: true, button: 0 }),
    );
    expect(trace.open).toBe(true);
  });

  it("leaves a collapsed trace alone when the click ends a text selection", () => {
    const trace = traceInBubble();
    trace.open = false;
    vi.spyOn(window, "getSelection").mockReturnValue({ isCollapsed: false });
    trace.dispatchEvent(new MouseEvent("click", { bubbles: true, button: 0 }));
    expect(trace.open).toBe(false);
  });
});

describe("reading clicks inside an OPEN trace never fold it", () => {
  it("keeps the trace open when the body (not the summary) is clicked", () => {
    const trace = traceInBubble();
    trace.open = true;
    trace.querySelector(".reasoning-body").dispatchEvent(
      new MouseEvent("click", { bubbles: true, button: 0 }),
    );
    expect(trace.open).toBe(true);
  });

  it("keeps the trace open when a selection-click lands in the body", () => {
    const trace = traceInBubble();
    trace.open = true;
    vi.spyOn(window, "getSelection").mockReturnValue({ isCollapsed: false });
    trace.querySelector(".reasoning-body").dispatchEvent(
      new MouseEvent("click", { bubbles: true, button: 0 }),
    );
    expect(trace.open).toBe(true);
  });

  it("the summary remains the one collapse control", () => {
    const trace = traceInBubble();
    trace.open = true;
    trace.querySelector("summary").dispatchEvent(
      new MouseEvent("click", { bubbles: true, button: 0 }),
    );
    expect(trace.open).toBe(false);
  });
});

describe("expanding is reading intent (pin release + jump pill)", () => {
  it("releases the transcript pin when the row expands from a body click", () => {
    const trace = traceInBubble();
    trace.open = false;
    expect(transcriptPin.enabled).toBe(true);
    trace.dispatchEvent(new MouseEvent("click", { bubbles: true, button: 0 }));
    expect(trace.open).toBe(true);
    expect(transcriptPin.enabled).toBe(false);
  });

  it("releases the transcript pin when the summary expands the trace", () => {
    const trace = traceInBubble();
    trace.open = false;
    trace.querySelector("summary").dispatchEvent(
      new MouseEvent("click", { bubbles: true, button: 0 }),
    );
    expect(trace.open).toBe(true);
    expect(transcriptPin.enabled).toBe(false);
  });

  it("shows the jump-latest pill for the released pin", () => {
    const trace = traceInBubble();
    trace.open = false;
    trace.dispatchEvent(new MouseEvent("click", { bubbles: true, button: 0 }));
    const pill = chat.querySelector("[data-jump-latest]");
    expect(pill).not.toBeNull();
    expect(pill.hidden).toBe(false);
  });

  it("does not release the pin when an open trace collapses", () => {
    const trace = traceInBubble();
    trace.open = true;
    transcriptPin.enabled = true;
    trace.querySelector("summary").dispatchEvent(
      new MouseEvent("click", { bubbles: true, button: 0 }),
    );
    expect(trace.open).toBe(false);
    expect(transcriptPin.enabled).toBe(true);
  });
});
