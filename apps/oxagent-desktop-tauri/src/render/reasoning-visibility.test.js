// Reasoning-visibility contract: the live trace
// NEVER auto-expands. A thinking
// phase renders as one collapsed summary row — brain glyph, "thinking… · Ns"
// label, a one-line preview of the latest thought, and a spinner — and only
// the operator's click expands it; their choice survives streaming re-renders
// in both directions. Once the answer starts, the row settles to
// "thought for Ns" and drops the live furniture. The persisted trace
// advertises its presence after reload the same way.

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat } from "../test/_harness.js";
import { renderChat, resolvePreviewLine } from "./chat.js";
import { patch } from "./_internal.js";
import { armReasoningCarry } from "../state/live-trace-open.js";

beforeEach(() => {
  state.sessions = [{ session_id: "s1", title: "T" }];
  state.selectedSessionId = "s1";
  state.providerConfig = { providers: [] };
  state.info = { model: "deepseek-v4-flash" };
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
  // Fresh transcript: clears the DOM and the identical-HTML fast-path cache
  // together — clearing the DOM by hand would leave the cache claiming the
  // next (identical) HTML is already painted. The intent book itself is
  // intent-only (never user state), so leftovers across tests can't restore
  // anything: a fresh element's first patch has no pre-diff open state.
  patch(chat, "");
  document.querySelector("#modal").close();
  document.querySelector("#modalContent").innerHTML = "";
});

function liveBubble(status, reasoning = "Let me think through this.") {
  state.streaming = {
    sessionId: "s1",
    status,
    reasoning,
    parsedReasoning: reasoning,
    content: status === "streaming" ? "Hello" : "",
    parsedContent: status === "streaming" ? "Hello" : "",
  };
  renderChat();
  return chat.querySelector("details.reasoning-trace");
}

describe("live thinking summary", () => {
  it("counts up elapsed seconds while the model is thinking, collapsed", () => {
    const now = Date.now();
    state.streaming = {
      sessionId: "s1",
      status: "reasoning",
      reasoning: "Let me think through this.",
      parsedReasoning: "Let me think through this.",
      content: "",
      reasoningStats: { chars: 26, startedAt: now - 8_000, lastDeltaAt: now - 500 },
    };
    renderChat();
    const trace = chat.querySelector("details.reasoning-trace");
    expect(trace).not.toBeNull();
    // One collapsed row — never an auto-expanded wall of thought text.
    expect(trace.hasAttribute("open")).toBe(false);
    expect(trace.querySelector("summary").textContent).toContain("thinking… · 8s");
  });

  it("carries the live think-row furniture: brain glyph and preview, no spinner", () => {
    const trace = liveBubble("reasoning");
    expect(trace.classList.contains("reasoning-trace--live")).toBe(true);
    expect(trace.querySelector("summary .rt-glyph svg")).not.toBeNull();
    expect(trace.querySelector("summary .reasoning-preview").textContent)
      .toContain("Let me think through this.");
    // The run's motion lives on the activity strip below the transcript —
    // the think row stays glyph + label + preview.
    expect(trace.querySelector("summary .loading-spinner")).toBeNull();
  });

  it("settles the summary to 'thought for' once the answer starts", () => {
    const now = Date.now();
    state.streaming = {
      sessionId: "s1",
      status: "streaming",
      reasoning: "Let me think through this.",
      parsedReasoning: "Let me think through this.",
      content: "Hello",
      parsedContent: "Hello",
      reasoningStats: { chars: 26, startedAt: now - 12_000, lastDeltaAt: now - 2_000 },
    };
    renderChat();
    const trace = chat.querySelector("details.reasoning-trace");
    expect(trace).not.toBeNull();
    expect(trace.hasAttribute("open")).toBe(false);
    expect(trace.querySelector("summary").textContent).toContain("thought for 10s");
    // Settled rows drop the live furniture — no spinner, no live sweep — but
    // KEEP the preview: the collapsed row's newest line is its at-a-glance
    // Signal, only the sweep motion and spinner were live-only.
    expect(trace.classList.contains("reasoning-trace--live")).toBe(false);
    expect(trace.querySelector("summary .loading-spinner")).toBeNull();
    const preview = trace.querySelector("summary .reasoning-preview");
    expect(preview).not.toBeNull();
    expect(preview.textContent).toBe("Let me think through this.");
  });
});

describe("live reasoning trace visibility", () => {
  it("stays collapsed during the pure-reasoning phase (never auto-expands)", () => {
    const trace = liveBubble("reasoning");
    expect(trace).not.toBeNull();
    expect(trace.hasAttribute("open")).toBe(false);
    // The full text is in the DOM behind the disclosure — one click away.
    expect(trace.textContent).toContain("Let me think through this.");
  });

  it("keeps the operator's EXPAND across streaming re-renders", () => {
    // The default flipped to collapsed, so the exposed direction of the
    // keyed tracker flips too: a delta frame re-imposing the template's
    // closed state must not snap an operator-opened trace shut within one
    // animation frame — the toggle reads as broken. patch()'s intent
    // tracker must restore their choice.
    const trace = liveBubble("reasoning");
    trace.open = true;
    // A new delta changes the markup, so the identical-HTML skip doesn't fire
    // and morphdom actually re-diffs — the worst case for the tracker. The
    // chat-pane template changes too (thread title), so the parent morph runs
    // over the transcript it skips — the background-refresh cadence that used
    // to clobber the recorded intent before the scoped patch re-imposed the
    // collapsed default.
    state.streaming.reasoning += " More thought.";
    state.streaming.parsedReasoning += " More thought.";
    state.sessions[0].title = "T — renamed";
    renderChat();
    expect(chat.querySelector("details.reasoning-trace").hasAttribute("open")).toBe(true);
  });

  it("keeps the operator's collapse across streaming re-renders", () => {
    const trace = liveBubble("reasoning");
    expect(trace.hasAttribute("open")).toBe(false);
    state.streaming.reasoning += " More thought.";
    state.streaming.parsedReasoning += " More thought.";
    renderChat();
    expect(chat.querySelector("details.reasoning-trace").hasAttribute("open")).toBe(false);
  });

  it("keeps the trace collapsed in the terminal keep-alive window", () => {
    const trace = liveBubble("done");
    expect(trace).not.toBeNull();
    expect(trace.hasAttribute("open")).toBe(false);
  });

  it("renders no trace while thinking without any reasoning text yet", () => {
    state.streaming = { sessionId: "s1", status: "thinking", reasoning: "", content: "" };
    renderChat();
    expect(chat.querySelector("details.reasoning-trace")).toBeNull();
  });

  it("renders the waiting think row, glyph + label only, before the first thought", () => {
    state.streaming = { sessionId: "s1", status: "thinking", reasoning: "", content: "" };
    renderChat();
    const row = chat.querySelector(".message-content.thinking-content");
    expect(row).not.toBeNull();
    expect(row.querySelector(".rt-glyph svg")).not.toBeNull();
    expect(row.querySelector(".rt-live-label").textContent).toContain("Thinking");
    // No per-bubble spinner — the activity strip below the transcript owns it.
    expect(row.querySelector(".loading-spinner")).toBeNull();
  });

  it("names a first-frame wait past the grace window, in the strip's own words", () => {
    // The bubble and the strip read ONE phase definition
    // (render/run-activity.js's liveTurnPhase), so one instant can never carry
    // two words — and the word must separate a slow provider from a stream
    // that never produced anything.
    const sent = Date.now() - 40_000;
    state.streaming = { sessionId: "s1", status: "thinking", reasoning: "", content: "", sentAt: sent, lastEventAt: sent };
    renderChat();
    const label = chat.querySelector(".message-content.thinking-content .rt-live-label");
    expect(label.textContent).toBe("Waiting on the model");
    expect(document.querySelector(".run-activity__label").textContent).toBe("Waiting on the model");
  });
});

describe("persisted reasoning trace affordance", () => {
  it("labels the trace with the measured duration on reload", () => {
    state.history = [
      {
        role: "user",
        content: "hi",
        timestamp: "2026-08-12T00:00:00Z",
      },
      {
        role: "assistant",
        content: "Hello there.",
        reasoning_content: "Let me think through this.",
        reasoning_ms: 84_000,
        timestamp: "2026-08-12T00:00:01Z",
      },
    ];
    renderChat();
    const trace = chat.querySelector("details.reasoning-trace");
    expect(trace).not.toBeNull();
    expect(trace.hasAttribute("open")).toBe(false);
    expect(trace.querySelector("summary").textContent).toContain("thought for 1m 24s");
    expect(trace.textContent).toContain("Let me think through this.");
  });

  it("carries the same brain glyph as the live think row", () => {
    state.history = [
      {
        role: "assistant",
        content: "Hello there.",
        reasoning_content: "Let me think through this.",
        reasoning_ms: 1_000,
        timestamp: "2026-08-12T00:00:01Z",
      },
    ];
    renderChat();
    const trace = chat.querySelector("details.reasoning-trace");
    expect(trace.querySelector("summary .rt-glyph svg")).not.toBeNull();
  });

  it("places the trace ABOVE the answer body (chronological; matches the live bubble)", () => {
    state.history = [
      {
        role: "assistant",
        content: "Hello there.",
        reasoning_content: "Let me think through this.",
        reasoning_ms: 1_000,
        timestamp: "2026-08-12T00:00:01Z",
      },
    ];
    renderChat();
    const bubble = chat.querySelector('article[data-message-role="assistant"]');
    const trace = bubble.querySelector("details.reasoning-trace");
    const content = bubble.querySelector(".message-content");
    expect(trace).not.toBeNull();
    expect(content).not.toBeNull();
    // Node.DOCUMENT_POSITION_FOLLOWING (4): content follows the trace in tree order.
    expect((trace.compareDocumentPosition(content) & 4) !== 0).toBe(true);
    expect(trace.nextElementSibling).toBe(content);
  });

  it("falls back to a char count for rows that predate reasoning_ms", () => {
    state.history = [
      {
        role: "assistant",
        content: "Hello there.",
        reasoning_content: "Let me think through this.",
        timestamp: "2026-08-12T00:00:01Z",
      },
    ];
    renderChat();
    const trace = chat.querySelector("details.reasoning-trace");
    expect(trace).not.toBeNull();
    expect(trace.querySelector("summary").textContent).toContain("thought · 26 chars");
  });

  it("renders no trace when reasoning_content is empty", () => {
    state.history = [
      {
        role: "assistant",
        content: "Plain answer.",
        reasoning_content: "",
        timestamp: "2026-08-12T00:00:01Z",
      },
    ];
    renderChat();
    expect(chat.querySelector("details.reasoning-trace")).toBeNull();
  });

  it("renders no trace when reasoning_content is absent", () => {
    state.history = [
      { role: "assistant", content: "Plain answer.", timestamp: "2026-08-12T00:00:01Z" },
    ];
    renderChat();
    expect(chat.querySelector("details.reasoning-trace")).toBeNull();
  });
});

describe("collapsed-thought preview", () => {
  const paintPersisted = (reasoningContent, id = 7) => {
    state.history = [
      { role: "user", content: "hi", timestamp: "2026-08-12T00:00:00Z" },
      {
        role: "assistant",
        id,
        content: "Done.",
        reasoning_content: reasoningContent,
        timestamp: "2026-08-12T00:00:01Z",
      },
    ];
    renderChat();
    return chat.querySelector(`details[data-details-key="reasoning:msg:${id}"]`);
  };

  it("shows the newest non-empty line on a collapsed persisted thought", () => {
    const trace = paintPersisted("first idea\n\nsecond idea\n\n  the newest signal  \n\n");
    const preview = trace.querySelector(".reasoning-preview");
    expect(preview).toBeTruthy();
    expect(preview.textContent).toBe("the newest signal");
  });

  it("shows no preview on a carried-open row — the body is the signal", () => {
    armReasoningCarry("s1", ["only thought"], 0);
    const trace = paintPersisted("only thought", 8);
    expect(trace.hasAttribute("open")).toBe(true);
    expect(trace.querySelector(".reasoning-preview")).toBeNull();
  });

  it("caps an absurdly long single line", () => {
    const trace = paintPersisted("x".repeat(500), 9);
    const preview = trace.querySelector(".reasoning-preview");
    expect(preview.textContent.length).toBeLessThanOrEqual(201);
    expect(preview.textContent.startsWith("xxx")).toBe(true);
  });

  it("renders no trace at all for whitespace-only reasoning", () => {
    expect(paintPersisted("   \n\n  ", 10)).toBeNull();
  });

  it("resolvePreviewLine scans past blank lines and normalizes carriage returns", () => {
    expect(resolvePreviewLine("a\r\n\r\nb")).toBe("b");
    expect(resolvePreviewLine("   \n\n")).toBe("");
    expect(resolvePreviewLine("")).toBe("");
    expect(resolvePreviewLine("  padded  ")).toBe("padded");
  });
});
