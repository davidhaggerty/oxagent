// The thinking step of a tool-call-only turn. The persisted row carries the
// model's reasoning (and its `reasoning_ms` span) with EMPTY content — that is
// the shape of every step that calls a tool. The transcript's rule ("a
// tool-call-only turn is represented solely by its tool cells") dropped the row
// with the empty bubble, so a tool-heavy run read as if the model never thought
// at all: the reasoning was on the wire, in the DB, and nowhere on screen.

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat } from "../test/_harness.js";
import { renderChat } from "./chat.js";
import { groupToolBlocks, toolGroupSummary } from "./tool-group.js";

const REASONING = "The link a model writes is schemeless, so the click lands on nothing.";

beforeEach(() => {
  state.sessions = [{ session_id: "s1", title: "T" }];
  state.selectedSessionId = "s1";
  state.providerConfig = { providers: [] };
  state.info = { model: "deepseek-flash" };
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
  state.toolRowGroups = true;
  document.querySelector("#modal").close();
  document.querySelector("#modalContent").innerHTML = "";
});

/// One model step that thought and then called a tool — no prose of its own.
function thinkingStep({ id = 2, callId = "call-1", name = "read", args = { path: "src/a.rs" } } = {}) {
  return {
    id,
    role: "assistant",
    content: "",
    reasoning_content: REASONING,
    reasoning_ms: 2100,
    tool_calls: [{ id: callId, name, arguments: args }],
  };
}

function toolResult(callId, name) {
  return {
    role: "tool",
    content: "ok",
    tool_call_id: callId,
    tool_results: [{ tool_name: name, output: "ok" }],
  };
}

describe("a tool-only turn's reasoning", () => {
  it("renders as one collapsed row above the cell it produced", () => {
    state.history = [
      { id: 1, role: "user", content: "go" },
      thinkingStep(),
      toolResult("call-1", "read"),
    ];
    renderChat();
    const rows = [...chat.querySelectorAll(".reasoning-trace")];
    expect(rows.length).toBe(1);
    // One row, never auto-expanded — the operator opens it.
    expect(rows[0].open).toBe(false);
    expect(rows[0].querySelector(".rt-label")?.textContent).toContain("thought for");
    expect(rows[0].querySelector(".reasoning-preview")?.textContent).toBeTruthy();
    // The thought precedes the cell it produced.
    const cell = chat.querySelector(".tool-call");
    expect(cell).toBeTruthy();
    expect(rows[0].compareDocumentPosition(cell) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    // And no empty assistant bubble was invented to carry it.
    expect(chat.querySelectorAll("article.message.assistant").length).toBe(0);
    // The text reaches the disclosed body, so an expand is not an empty panel.
    expect(rows[0].querySelector(".reasoning-body")?.textContent).toContain("schemeless");
  });

  it("keeps a talking turn's thought inside its own bubble", () => {
    state.history = [
      { id: 1, role: "user", content: "go" },
      {
        ...thinkingStep({ id: 2, callId: "call-2", name: "edit", args: { path: "src/a.rs" } }),
        content: "Patched it.",
      },
      toolResult("call-2", "edit"),
    ];
    renderChat();
    const rows = [...chat.querySelectorAll(".reasoning-trace")];
    expect(rows.length).toBe(1);
    expect(chat.querySelector("article.message.assistant .reasoning-trace")).toBeTruthy();
  });

  it("still renders nothing for a step with no reasoning text", () => {
    state.history = [
      { id: 1, role: "user", content: "go" },
      { ...thinkingStep(), reasoning_content: null, reasoning_ms: null },
      toolResult("call-1", "read"),
    ];
    renderChat();
    expect(chat.querySelectorAll(".reasoning-trace").length).toBe(0);
  });
});

describe("a thought inside a folded run", () => {
  it("does not break the Explore fold, and does not count as a call", () => {
    const grouped = groupToolBlocks([
      { kind: "tool", toolCall: { id: "a", name: "read", arguments: { path: "a.rs" } }, messageIndex: 0 },
      { kind: "reasoning", message: { reasoning_content: REASONING }, messageIndex: 1 },
      { kind: "tool", toolCall: { id: "b", name: "glob", arguments: { pattern: "*" } }, messageIndex: 2 },
    ]);
    expect(grouped.length).toBe(1);
    expect(grouped[0].kind).toBe("tool-group");
    expect(grouped[0].calls.length).toBe(3);
    // The summary counts the two CALLS, never the thought riding between them.
    expect(toolGroupSummary("explore", grouped[0].calls)).toBe("1 file · 1 list");
  });

  it("leaves a lone call flat even when it thought first", () => {
    const grouped = groupToolBlocks([
      { kind: "reasoning", message: { reasoning_content: REASONING }, messageIndex: 0 },
      { kind: "tool", toolCall: { id: "a", name: "read", arguments: { path: "a.rs" } }, messageIndex: 1 },
    ]);
    expect(grouped.map((b) => b.kind)).toEqual(["reasoning", "tool"]);
  });

  it("renders the thought above the call it precedes, inside the fold", () => {
    state.history = [
      { id: 1, role: "user", content: "go" },
      thinkingStep({ id: 2, callId: "call-a", name: "read", args: { path: "a.rs" } }),
      thinkingStep({ id: 4, callId: "call-b", name: "read", args: { path: "b.rs" } }),
    ];
    renderChat();
    const group = chat.querySelector(".tool-call--group");
    expect(group).toBeTruthy();
    expect(group.querySelector(".tc-group-count")?.textContent).toBe("2 files");
    expect(group.querySelectorAll(".reasoning-trace").length).toBe(1);
    expect(group.querySelectorAll(".tool-call:not(.tool-call--group)").length).toBe(2);
  });
});
