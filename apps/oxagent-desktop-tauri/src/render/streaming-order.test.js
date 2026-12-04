// Streaming-order plan Phases 2–4 render tests (the row-stamping fast path
// injects data-rrow ahead of class on a row's opening tag, so these regexes
// match class wherever it lands in the tag): the live bubble renders its
// chronological rows in arrival order, failed tool rows default open with
// their evidence, and a mid-run history reload never doubles the run's cells
// (one authority per run — the bubble — until finalize swaps).

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, chat, invokeMock } from "../test/_harness.js";
import { renderChat } from "../render/chat.js";

beforeEach(() => {
  invokeMock.mockReset();
  invokeMock.mockImplementation(() => Promise.resolve("{}"));
  state.selectedSessionId = "s1";
  state.sessions = [{ session_id: "s1", title: "Test" }];
  state.history = [];
  state.streaming = null;
  state.centerTab = "chat";
});

const envelope = (sequence, activity, swarm = null) => ({
  sequence,
  session_id: "s1",
  run_id: "r1",
  swarm,
  activity,
});

describe("live bubble chronological render", () => {
  it("renders reason → text → tool → text rows in arrival order", async () => {
    const { freshStreamingState, applyStreamActivityPayload } = await import("../state/streaming.js");
    const s = freshStreamingState("s1");
    s.status = "streaming";
    state.streaming = s;
    let seq = 0;
    const feed = (activity) => applyStreamActivityPayload(s, envelope(++seq, activity));
    feed({ type: "reasoning_delta", delta: "thinking", accumulated: "thinking" });
    feed({ type: "content_delta", delta: "Plan: ", accumulated: "Plan: " });
    feed({ type: "tool_started", tool_call_id: "c1", tool_name: "process_exec", summary: "ran git status", arguments_json: '{"command":"git status"}' });
    feed({ type: "tool_completed", tool_call_id: "c1", tool_name: "process_exec", summary: "ran git status", success: true, duration_ms: 42, arguments_json: '{"command":"git status"}', output_preview: "On branch main" });
    feed({ type: "content_delta", delta: "done.", accumulated: "Plan: done." });

    renderChat();
    const html = chat.innerHTML;
    const reasoningIdx = html.indexOf("reasoning-trace");
    const planIdx = html.indexOf("Plan: ");
    const toolIdx = html.indexOf("ran command");
    const doneIdx = html.lastIndexOf("done.");
    expect(reasoningIdx).toBeGreaterThan(-1);
    expect(reasoningIdx).toBeLessThan(planIdx);
    expect(planIdx).toBeLessThan(toolIdx);
    expect(toolIdx).toBeLessThan(doneIdx);
    expect(html).toContain("git status");
  });

  it("renders a failed live tool row open by default with error + arguments evidence", async () => {
    const { freshStreamingState, applyStreamActivityPayload } = await import("../state/streaming.js");
    const s = freshStreamingState("s1");
    s.status = "executing";
    state.streaming = s;
    applyStreamActivityPayload(s, envelope(1, {
      type: "tool_started", tool_call_id: "c-fail", tool_name: "process_exec", summary: "ran git checkout",
      arguments_json: '{"command":"git checkout 5b457c0 -- ."}',
    }));
    applyStreamActivityPayload(s, envelope(2, {
      type: "tool_completed", tool_call_id: "c-fail", tool_name: "process_exec", summary: "ran git checkout",
      success: false, duration_ms: 88,
      arguments_json: '{"command":"git checkout 5b457c0 -- ."}',
      error: "sandbox denied write to /workspace",
      output_preview: "fatal: unable to write",
    }));

    renderChat();
    const html = chat.innerHTML;
    const details = html.match(/<details[^>]*class="tool-call tool-call--live tool-call--failed"[^>]*>/);
    expect(details).toBeTruthy();
    // Contract update: the failed row stays collapsed; its reason
    // rides the dotted-underline affordance in the summary.
    expect(details[0]).not.toContain("open");
    expect(html).toContain('class="tc-fail-word"');
    expect(html).toContain("sandbox denied write to /workspace");
    expect(html).toContain("git checkout 5b457c0 -- .");
    expect(html).toContain("fatal: unable to write");
  });

  it("renders a succeeded live tool row collapsed by default", async () => {
    const { freshStreamingState, applyStreamActivityPayload } = await import("../state/streaming.js");
    const s = freshStreamingState("s1");
    s.status = "executing";
    state.streaming = s;
    applyStreamActivityPayload(s, envelope(1, {
      type: "tool_started", tool_call_id: "c-ok", tool_name: "read", summary: "read", arguments_json: '{"path":"README.md"}',
    }));
    applyStreamActivityPayload(s, envelope(2, {
      type: "tool_completed", tool_call_id: "c-ok", tool_name: "read", summary: "read",
      success: true, duration_ms: 7, arguments_json: '{"path":"README.md"}', output_preview: "# Title",
    }));
    renderChat();
    const html = chat.innerHTML;
    const details = html.match(/<details[^>]*class="tool-call tool-call--live"[^>]*>/);
    expect(details).toBeTruthy();
    expect(details[0]).not.toContain("open");
  });
});

describe("one authority per run — live vs persisted dedupe (Phase 3)", () => {
  it("suppresses the live run's persisted cells during a mid-run reload, renders them once after finalize", async () => {
    const { freshStreamingState, applyStreamActivityPayload } = await import("../state/streaming.js");
    const s = freshStreamingState("s1");
    s.status = "executing";
    state.streaming = s;
    applyStreamActivityPayload(s, envelope(1, {
      type: "tool_started", tool_call_id: "tc-9", tool_name: "write", summary: "wrote src/state.js",
    }));
    applyStreamActivityPayload(s, envelope(2, {
      type: "tool_completed", tool_call_id: "tc-9", tool_name: "write", summary: "wrote src/state.js",
      success: false, duration_ms: 10, error: "denied",
    }));

    // A mid-run reload splices the run's persisted rows (the call's message
    // persists BEFORE the approval gate) into history above the bubble.
    state.history = [
      { role: "user", content: "go" },
      {
        role: "assistant",
        content: "",
        tool_calls: [{ id: "tc-9", name: "write", arguments: {} }],
      },
      { role: "tool", tool_call_id: "tc-9", content: "denied" },
    ];

    renderChat();
    const liveHtml = chat.innerHTML;
    // Exactly one rendering of the call — the live row (failed → open).
    // Counted via the keyed block identity (data-tkey embedding the call id),
    // not the raw id string: a tool cell now carries both its own markup and
    // the tkey attribute embedding the id, so the raw count reads 2 for ONE
    // cell. The key also embeds the block's history position
    // (`tool-<messageIndex>-tc-9`) so per-turn-restarting provider ids can
    // never collide — the duplicate-key leak that smeared chat cells across
    // other tabs (see test/tab-leak.test.js).
    expect(liveHtml.match(/data-tkey="tool-\d+-tc-9"/g) || []).toHaveLength(0);
    expect(liveHtml.match(/tc-9/g) || []).toHaveLength(1);
    expect(liveHtml).toContain("tool-call--live");

    // Finalize: the bubble yields, the persisted transcript alone renders the
    // same cells — once, with no duplicates.
    state.streaming = null;
    renderChat();
    const finalHtml = chat.innerHTML;
    expect(finalHtml.match(/data-tkey="tool-\d+-tc-9"/g) || []).toHaveLength(1);
    expect(finalHtml).not.toContain("tool-call--live");
  });

  it("keeps a sibling row live when a parallel wave's first call completes", async () => {
    // A wave starts two read rows before either finishes. The rows fold
    // chronologically, so the first completion must settle exactly one row and
    // leave the other spinning — and the running label must fall to the
    // survivor instead of going blank while it works.
    const { freshStreamingState, applyStreamActivityPayload } = await import("../state/streaming.js");
    const s = freshStreamingState("s1");
    s.status = "streaming";
    state.streaming = s;
    let seq = 0;
    const feed = (activity) => applyStreamActivityPayload(s, envelope(++seq, activity));
    feed({ type: "tool_started", tool_call_id: "w1", tool_name: "read", summary: "read src/a.rs", arguments_json: '{"path":"src/a.rs"}' });
    feed({ type: "tool_started", tool_call_id: "w2", tool_name: "grep", summary: "grep needle", arguments_json: '{"pattern":"needle"}' });

    renderChat();
    let html = chat.innerHTML;
    expect(html).toContain("src/a.rs");
    expect(html).toContain("needle");
    expect(html.match(/tc-glyph tc-run/g) || []).toHaveLength(2);

    feed({ type: "tool_completed", tool_call_id: "w1", tool_name: "read", summary: "read src/a.rs", success: true, duration_ms: 12 });
    const rows = s.events.filter((row) => row.kind === "tool");
    expect(rows.find((row) => row.toolCallId === "w1").done).toBe(true);
    expect(rows.find((row) => row.toolCallId === "w2").done).toBe(false);
    expect(s.activeTool?.toolCallId).toBe("w2");
    expect(s.status).toBe("executing");
    renderChat();
    html = chat.innerHTML;
    expect(html.match(/tc-glyph tc-run/g) || []).toHaveLength(1);

    feed({ type: "tool_completed", tool_call_id: "w2", tool_name: "grep", summary: "grep needle", success: true, duration_ms: 9 });
    expect(s.activeTool).toBe(null);
    expect(s.events.filter((row) => row.kind === "tool").every((row) => row.done)).toBe(true);
    renderChat();
    html = chat.innerHTML;
    expect(html).toContain("src/a.rs");
    expect(html).toContain("needle");
    expect(html.match(/tc-glyph tc-run/g) || []).toHaveLength(0);
  });
});
