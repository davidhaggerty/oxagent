// Tests for the terminal-coding-agent transcript surface: flat role-token
// message heads (no chat avatars), inline collapsible tool-call cells, and the
// composer's terminal-prompt affordances. Pinned here so a future "make it
// look more like a messaging app" refactor surfaces as test failures rather
// than a silent visual drift.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "./_harness.js";

beforeEach(() => {
  state.streaming = null;
  state.sendingSessionId = null;
  state.selectedSessionId = "s1";
  state.error = null;
  state.sessions = [{ session_id: "s1", title: "Test", message_count: 0 }];
  state.history = [];
  state.drafts = {};
  state.attachments = [];
  state.fleet = { selected_agent_id: null };
  state.centerTab = "chat";
});

describe("terminal transcript — message heads", () => {
  it("renders both identity presentations; terminal head shown, classic head present but hidden by density", async () => {
    const { renderChat } = await import("../render.js");
    const { chat } = await import("../state.js");
    state.history = [
      { role: "user", content: "hello oxagent", timestamp: "2026-07-27T00:00:00Z" },
      { role: "assistant", content: "hi there", model: "gpt-4o", timestamp: "2026-07-27T00:00:01Z" },
    ];
    renderChat();
    const list = chat.querySelector(".message-list");
    const user = list.querySelector(".message.user");
    const assistant = list.querySelector(".message.assistant");
    // The terminal head (role-token + inline mark for assistant) carries the
    // identity under terminal density.
    expect(user.querySelector(".terminal-head .role-token.user")).toBeTruthy();
    expect(assistant.querySelector(".terminal-head .role-token.assistant")).toBeTruthy();
    // The assistant keeps the inline ox-mark glyph so the brand stays present.
    expect(assistant.querySelector(".role-mark")).toBeTruthy();
    // User has no mark glyph — only the amber `user` token.
    expect(user.querySelector(".role-mark")).toBeNull();
    // The classic head (avatar + "OxAgent"/"You" author) is in the DOM too —
    // density gates which is visible, so both shapes ship in the markup. This
    // keeps the morphdom diff stable across a live density toggle.
    expect(assistant.querySelector(".classic-head .message-author").textContent).toBe("OxAgent");
    expect(user.querySelector(".classic-head .message-author").textContent).toBe("You");
    expect(assistant.querySelector(".message-avatar .mark svg")).toBeTruthy();
    expect(user.querySelector(".message-avatar.user-avatar")).toBeTruthy();
    // Model attribution survives on both heads.
    expect(assistant.querySelectorAll(".message-model").length).toBe(2);
  });
});

describe("terminal transcript — inline tool-call cells", () => {
  it("interleaves a tool call + its result as collapsible cells", async () => {
    const { renderChat } = await import("../render.js");
    const { chat } = await import("../state.js");
    state.history = [
      { role: "user", content: "run the tests", timestamp: "2026-07-27T00:00:00Z" },
      {
        role: "assistant",
        content: "",
        timestamp: "2026-07-27T00:00:01Z",
        tool_calls: [{ id: "call_1", name: "process_exec", arguments: { command: "cargo test" } }],
      },
      {
        role: "tool",
        tool_call_id: "call_1",
        content: "test result: ok. 3 passed",
        timestamp: "2026-07-27T00:00:02Z",
        tool_results: [{ tool_name: "process_exec", output: "test result: ok. 3 passed" }],
      },
      { role: "assistant", content: "All green.", model: "gpt-4o", timestamp: "2026-07-27T00:00:03Z" },
    ];
    renderChat();
    const list = chat.querySelector(".message-list");
    // The tool-call-only assistant turn produces no empty bubble — only the cell.
    const cells = list.querySelectorAll("details.tool-call");
    expect(cells.length).toBe(1);
    const summary = cells[0].querySelector("summary");
    // Verb derived from tool name; target carries the command.
    expect(summary.querySelector(".tc-verb").textContent).toContain("ran command");
    expect(summary.querySelector(".tc-target").textContent).toContain("cargo test");
    // The paired result output is rendered inside the cell (collapsible body).
    expect(cells[0].querySelector(".tc-output").textContent).toContain("3 passed");
    // No tool-message bubble leaks into the transcript.
    expect(list.querySelector(".message.tool")).toBeNull();
  });

  it("renders an empty-bubble-free transcript when an assistant turn is tool-call-only", async () => {
    const { renderChat } = await import("../render.js");
    const { chat } = await import("../state.js");
    state.history = [
      { role: "user", content: "list files", timestamp: "2026-07-27T00:00:00Z" },
      {
        role: "assistant",
        content: "",
        timestamp: "2026-07-27T00:00:01Z",
        tool_calls: [{ id: "c1", name: "glob", arguments: { pattern: "**/*" } }],
      },
    ];
    renderChat();
    const list = chat.querySelector(".message-list");
    // One user message bubble, one tool cell, no empty assistant bubble.
    expect(list.querySelectorAll(".message.user").length).toBe(1);
    expect(list.querySelectorAll(".message.assistant").length).toBe(0);
    expect(list.querySelectorAll(".tool-call").length).toBe(1);
    // The fixture's call has no result row, so the cell is an orphan — under
    // The summary-only lifecycle contract it renders as a static
    // stopped row, not an expandable details.
    expect(list.querySelector(".tool-call--static")).toBeTruthy();
  });

  it("marks a tool call waiting on approval as pending, not completed", async () => {
    const { renderChat } = await import("../render.js");
    const { chat } = await import("../state.js");
    // The tool-call message is persisted BEFORE the approval gate fires; the
    // result message only lands after approval. Without the pending marker the
    // cell would read "▸ wrote hello.txt" while the run is parked on the
    // floater (reproduced live against the running app).
    state.history = [
      { role: "user", content: "create the file", timestamp: "2026-07-27T00:00:00Z" },
      {
        role: "assistant",
        content: "",
        timestamp: "2026-07-27T00:00:01Z",
        tool_calls: [{ id: "call_9", name: "write", arguments: { path: "hello.txt", content: "hello world" } }],
      },
    ];
    state.streaming = {
      sessionId: "s1",
      status: "executing",
      pendingApproval: {
        approvalId: "a9",
        toolCallId: "call_9",
        toolName: "write",
        preview: "create hello.txt",
        reason: undefined,
      },
    };
    renderChat();
    const list = chat.querySelector(".message-list");
    // The pending cell is a STATIC summary-only row — no chevron to
    // open onto the guaranteed-empty body it used to carry.
    const cell = list.querySelector(".tool-call--static");
    expect(cell).toBeTruthy();
    expect(cell.tagName).toBe("DIV");
    const summary = cell.querySelector(".tc-static-summary");
    // Pending marker: pause icon (aria-hidden SVG) + amber class + explicit note.
    expect(summary.querySelector(".tc-glyph.tc-pending").innerHTML).toContain('width="3.4"'); // pause bars
    expect(summary.querySelector(".tc-pending-note").textContent).toContain("waiting for approval");
    // The action verb + target are still shown so the reader knows WHAT waits.
    expect(summary.querySelector(".tc-verb").textContent).toContain("wrote");
    expect(summary.querySelector(".tc-target").textContent).toContain("hello.txt");
  });

  it("does not mark a pending approval from a different session's run", async () => {
    const { renderChat } = await import("../render.js");
    const { chat } = await import("../state.js");
    state.history = [
      {
        role: "assistant",
        content: "",
        timestamp: "2026-07-27T00:00:01Z",
        tool_calls: [{ id: "call_1", name: "write", arguments: { path: "hello.txt" } }],
      },
    ];
    // A background run on another thread holds the pending approval.
    state.streaming = {
      sessionId: "other",
      status: "executing",
      pendingApproval: { approvalId: "a1", toolCallId: "call_1", toolName: "write", preview: "create hello.txt" },
    };
    renderChat();
    const list = chat.querySelector(".message-list");
    // The un-approved call on THIS thread has no result row, so it renders as
    // A static stopped row — the leak check is that no pending
    // marker from the OTHER thread's approval shows on it.
    const summary = list.querySelector(".tool-call--static .tc-static-summary");
    expect(summary).toBeTruthy();
    expect(summary.querySelector(".tc-glyph.tc-pending")).toBeNull();
    expect(summary.querySelector(".tc-pending-note")).toBeNull();
    expect(summary.textContent).toContain("stopped");
  });
});

describe("terminal composer", () => {
  it("renders the ❯ prompt glyph and the shortcut hint line", async () => {
    const { renderChat } = await import("../render.js");
    const { chat } = await import("../state.js");
    renderChat();
    const composer = chat.querySelector("form.composer");
    expect(composer).toBeTruthy();
    // The prompt glyph + textarea sit in the input row.
    expect(composer.querySelector(".composer-prompt")?.textContent).toContain("❯");
    expect(composer.querySelector('textarea[data-input="draft"]')).toBeTruthy();
    // The shortcut hint line is gone — the footer is the pill row plus one
    // action pill; tooltips own the semantics. ("@ attach" was removed long
    // ago for advertising a shortcut with no handler; the whole line followed.)
    expect(composer.querySelector(".composer-footer .hint")).toBeNull();
  });
});

// Smoke-test that parse() (the morphdom patch wrapper) accepts the new
// structure without complaining — catches malformed HTML in the templates.
describe("template well-formedness", () => {
  it("parses a transcript with tool cells without error", async () => {
    const { renderChat } = await import("../render.js");
    const { chat } = await import("../state.js");
    state.history = [
      { role: "user", content: "go", timestamp: "2026-07-27T00:00:00Z" },
      { role: "assistant", content: "done", timestamp: "2026-07-27T00:00:01Z" },
    ];
    expect(() => renderChat()).not.toThrow();
    // Re-render to exercise the morphdom diff path (template → live DOM).
    renderChat();
    expect(chat.querySelector(".message-list").children.length).toBeGreaterThanOrEqual(2);
  });
});

// F-HIG-6's contract, pinned: mid-stream the live head names the role and
// nothing else — the model name is unknown until the turn settles, so the head
// carries neither a model slot nor a separator that could render against an
// empty one. Attribution lives on the sealed head, and only when a model is
// actually known; an unknown model must never render as an empty slot.
describe("terminal transcript — live streaming head (F-HIG-6)", () => {
  const envelope = (sequence, activity) => ({
    sequence,
    session_id: "s1",
    run_id: "r1",
    activity,
  });

  it("mid-stream body head shows the role token only — no model slot, no separator", async () => {
    const { renderChat } = await import("../render.js");
    const { chat } = await import("../state.js");
    const { freshStreamingState, applyStreamActivityPayload } = await import("../state/streaming.js");
    const s = freshStreamingState("s1");
    state.streaming = s;
    applyStreamActivityPayload(s, envelope(1, { type: "content_delta", delta: "partial answer", accumulated: "partial answer" }));
    // "streaming" is the real mid-token status (LIVE_STREAM_STATUSES: thinking
    // / reasoning / streaming / executing) — the phase F-HIG-6 fires in.
    s.status = "streaming";
    renderChat();
    const bubble = chat.querySelector('[data-tkey="live-bubble"]');
    expect(bubble).not.toBeNull();
    const head = bubble.querySelector(".terminal-head");
    expect(head.querySelector(".role-token.assistant")?.textContent).toBe("assistant");
    expect(head.querySelector(".message-model")).toBeNull();
    expect(head.textContent).not.toContain(":");
    // The classic head carries the product author mid-stream, never a model slot.
    expect(bubble.querySelector(".classic-head .message-author").textContent).toBe("OxAgent");
    expect(bubble.querySelector(".classic-head .message-model")).toBeNull();
  });

  it("thinking placeholder head shows the role token only", async () => {
    const { renderChat } = await import("../render.js");
    const { chat } = await import("../state.js");
    const { freshStreamingState } = await import("../state/streaming.js");
    state.streaming = freshStreamingState("s1");
    renderChat();
    const bubble = chat.querySelector('[data-tkey="live-bubble"]');
    expect(bubble).not.toBeNull();
    const head = bubble.querySelector(".terminal-head");
    expect(head.querySelector(".role-token.assistant")?.textContent).toBe("assistant");
    expect(head.querySelector(".message-model")).toBeNull();
    expect(head.textContent).not.toContain(":");
  });

  it("a sealed assistant bubble with an unknown model renders no model slot", async () => {
    const { renderChat } = await import("../render.js");
    const { chat } = await import("../state.js");
    state.history = [
      { role: "assistant", content: "done", timestamp: "2026-07-27T00:00:01Z" },
    ];
    renderChat();
    const assistant = chat.querySelector(".message.assistant");
    expect(assistant).not.toBeNull();
    expect(assistant.querySelector(".role-token.assistant")?.textContent).toBe("assistant");
    // Unknown model → the slot is omitted entirely (guard at the model-line
    // template). The sealed head legitimately carries a timestamp whose clock
    // text contains ":", so the no-separator pin lives on the live heads only.
    expect(assistant.querySelector(".message-model")).toBeNull();
  });
});
