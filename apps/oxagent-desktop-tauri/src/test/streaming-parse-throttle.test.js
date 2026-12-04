// Regression tests for the streaming markdown-parse throttle's trailing
// edge. The leading-edge-only throttle froze a text segment on its first
// chunk whenever the rest of the segment arrived inside the PARSE_THROTTLE_MS
// window (fast providers burst): row.parsedText stayed at the first chunk
// ("All", "En", "Final") while row.text held the full sentence, and no later
// event ever re-parsed it once the model moved on to a tool call.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state, invokeMock } from "./_harness.js";

let channel = null;
let resolveInvoke = null;
let nextSequence = 1;

beforeEach(() => {
  vi.useFakeTimers();
  invokeMock.mockReset();
  invokeMock.mockImplementation((cmd, opts) => {
    if (cmd === "stream_agent_activity") {
      channel = opts?.onEvent;
      return new Promise((r) => { resolveInvoke = r; });
    }
    return Promise.resolve("{}");
  });
  state.streaming = null;
  state.sendingSessionId = null;
  state.selectedSessionId = "s1";
  state.history = [];
  state.sessions = [{ session_id: "s1", title: "Test", message_count: 0 }];
  state.drafts = {};
  state.attachments = [];
  state.messageQueue = {};
  channel = null;
  resolveInvoke = null;
  nextSequence = 1;
});

afterEach(() => {
  vi.useRealTimers();
});

function emitActivity(activity) {
  channel?.onmessage?.({
    type: "activity",
    payload: { sequence: nextSequence++, session_id: "s1", run_id: "r1", activity },
  });
}

function lastTextRow(s) {
  return (s.events || []).filter((r) => r.kind === "text").pop();
}

describe("streaming parse throttle trailing edge", () => {
  it("a fast burst renders its full text, not just the first chunk", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const send = streamSend("hello");
    await vi.waitFor(() => expect(channel).not.toBeNull());

    // The first chunk lands alone and parses immediately.
    emitActivity({ type: "content_delta", delta: "All", accumulated: "All", accumulated_truncated: false });
    const s = state.streaming;
    const row = lastTextRow(s);
    expect(row.parsedText).toContain("All");

    // The rest of the segment lands inside the throttle window (same fake
    // clock tick): the leading edge skips the parse, row.text still grows.
    emitActivity({
      type: "content_delta",
      delta: " eight suites and syntax checks clean.",
      accumulated: "All eight suites and syntax checks clean.",
      accumulated_truncated: false,
    });
    expect(row.text).toBe("All eight suites and syntax checks clean.");
    expect(row.parsedText).not.toContain("eight suites");

    // The model moved on to a tool call — no further content delta would
    // ever trigger the parse that shows the full text.
    emitActivity({ type: "tool_started", tool_call_id: "t1", tool_name: "process_exec", summary: "ran" });
    await vi.advanceTimersByTimeAsync(90);

    expect(row.parsedText).toContain("eight suites");
    // The legacy whole-run mirror (s.parsedContent) is no longer maintained
    // per delta — the full-content parse it required was the freeze vector —
    // so the row's own trailing parse is the contract under test here.

    emitActivity({ type: "run_completed", status: "completed", content: "done", reasoning: null, error: null });
    resolveInvoke();
    await send;
  });

  it("a burst sealed by a later reasoning row still parses in full", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const send = streamSend("hello");
    await vi.waitFor(() => expect(channel).not.toBeNull());

    emitActivity({ type: "content_delta", delta: "En", accumulated: "En", accumulated_truncated: false });
    emitActivity({
      type: "content_delta",
      delta: "ough of the shape is clear.",
      accumulated: "Enough of the shape is clear.",
      accumulated_truncated: false,
    });
    const s = state.streaming;
    const row = lastTextRow(s);
    // A reasoning phase starts right after the burst — the text row is no
    // longer the last row, but its trailing parse must still run.
    emitActivity({ type: "reasoning_delta", delta: "thinking", accumulated: "thinking", accumulated_truncated: false });
    await vi.advanceTimersByTimeAsync(90);

    expect(row.parsedText).toContain("Enough of the shape is clear.");

    emitActivity({ type: "run_completed", status: "completed", content: "done", reasoning: null, error: null });
    resolveInvoke();
    await send;
  });
});

// The 2026-09-14 freeze: per throttle window the reducer re-parsed the ENTIRE
// accumulated content AND the ENTIRE reasoning trace into the legacy
// s.parsedContent / s.parsedReasoning mirrors — per-delta work scaled with the
// whole message, not the growing tail, and a megabyte-scale reasoning phase
// starved the webview main thread. The mirrors are now parsed lazily at render
// time (only the no-rows legacy shape reads them), and measured parse cost
// stretches the parse cadence (backpressure) instead of letting one huge
// segment re-parse at full 80ms throttle.
describe("streaming parse budget (freeze fix)", () => {
  it("never re-parses the whole-run mirrors while rows are folded", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const send = streamSend("hello");
    await vi.waitFor(() => expect(channel).not.toBeNull());

    emitActivity({ type: "content_delta", delta: "Answer part one.", accumulated: "Answer part one.", accumulated_truncated: false });
    emitActivity({ type: "reasoning_delta", delta: "thinking…", accumulated: "thinking…", accumulated_truncated: false });
    const s = state.streaming;
    expect((s.events || []).length).toBeGreaterThanOrEqual(2);

    // Many more deltas land — the whole-run mirrors must stay untouched.
    for (let i = 0; i < 5; i += 1) {
      emitActivity({
        type: "content_delta",
        delta: ` more ${i}`,
        accumulated: `Answer part one. more 0 more ${i}`,
        accumulated_truncated: true,
      });
    }
    expect(s.parsedContent).toBe("");
    expect(s.parsedReasoning).toBe("");

    emitActivity({ type: "run_completed", status: "completed", content: "done", reasoning: null, error: null });
    resolveInvoke();
    await send;
  });

  it("an expensive parse stretches the next parse window (backpressure)", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const send = streamSend("hello");
    await vi.waitFor(() => expect(channel).not.toBeNull());

    emitActivity({ type: "content_delta", delta: "first", accumulated: "first", accumulated_truncated: false });
    const s = state.streaming;
    const row = lastTextRow(s);
    expect(row.parsedText).toContain("first");

    // Simulate a measured-expensive parse (the field noteParseCost writes).
    s.parseBackoffMs = 5000;
    emitActivity({
      type: "content_delta",
      delta: " second",
      accumulated: "first second",
      accumulated_truncated: true,
    });
    // The base throttle (80ms) would have re-parsed by now; the backoff holds.
    await vi.advanceTimersByTimeAsync(200);
    expect(row.parsedText).not.toContain("second");

    // The trailing parse still fires once the backoff window passes — the
    // segment is never stuck, just repainted on a slower cadence.
    await vi.advanceTimersByTimeAsync(5100);
    expect(row.parsedText).toContain("second");

    emitActivity({ type: "run_completed", status: "completed", content: "done", reasoning: null, error: null });
    resolveInvoke();
    await send;
  });

  it("the terminal frame still parses exactly, regardless of backoff", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const send = streamSend("hello");
    await vi.waitFor(() => expect(channel).not.toBeNull());

    emitActivity({ type: "content_delta", delta: "partial", accumulated: "partial", accumulated_truncated: false });
    const s = state.streaming;
    s.parseBackoffMs = 60_000; // an extreme backoff must not hide the finale

    emitActivity({ type: "run_completed", status: "completed", content: "the full final answer", reasoning: null, error: null });
    const finalRow = s.events.filter((r) => r.kind === "text").pop();
    expect(finalRow.final).toBe(true);
    expect(finalRow.parsedText).toContain("the full final answer");

    resolveInvoke();
    await send;
  });
});

// The incremental streaming parser (markdown-blocks.js) rides the live rows:
// each accepted parse records the exact text it covered (parsedTextSource —
// the render tail shows the uncovered suffix as plain text between cycles)
// and carries the frozen-prefix state forward (streamState). The seal paths
// parse the whole text authoritatively and drop the state.
describe("incremental parse state contracts", () => {
  it("accepted parses record their covered text and thread the frozen state", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const send = streamSend("hello");
    await vi.waitFor(() => expect(channel).not.toBeNull());

    emitActivity({ type: "content_delta", delta: "One.\n\nTwo.", accumulated: "One.\n\nTwo.", accumulated_truncated: false });
    let row = lastTextRow(state.streaming);
    expect(row.parsedText).toContain("Two.");

    emitActivity({
      type: "content_delta",
      delta: "\n\nThree.\n\nFour.",
      accumulated: "One.\n\nTwo.\n\nThree.\n\nFour.",
      accumulated_truncated: false,
    });
    row = lastTextRow(state.streaming);
    // Four blocks now — the frozen boundary engages.
    await vi.advanceTimersByTimeAsync(90);
    expect(row.text).toBe("One.\n\nTwo.\n\nThree.\n\nFour.");
    expect(row.parsedTextSource).toBe(row.text);
    expect(row.parsedText).toContain("Four.");
    if (row.streamState !== null) {
      expect(typeof row.streamState.offset).toBe("number");
      expect(row.streamState.offset).toBeGreaterThan(0);
    }

    emitActivity({ type: "run_completed", status: "completed", content: "done", reasoning: null, error: null });
    resolveInvoke();
    await send;
  });

  it("sealing a row drops the incremental state and records full coverage", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const send = streamSend("hello");
    await vi.waitFor(() => expect(channel).not.toBeNull());

    emitActivity({ type: "content_delta", delta: "One.\n\nTwo.\n\nThree.", accumulated: "One.\n\nTwo.\n\nThree.", accumulated_truncated: false });
    const row = lastTextRow(state.streaming);
    emitActivity({ type: "tool_started", tool_call_id: "t1", tool_name: "read", summary: "reading" });
    await vi.advanceTimersByTimeAsync(90);

    expect(row.textDirty).toBe(false);
    expect(row.parsedTextSource).toBe(row.text);
    expect(row.streamState).toBeNull();

    emitActivity({ type: "run_completed", status: "completed", content: "done", reasoning: null, error: null });
    resolveInvoke();
    await send;
  });
});
