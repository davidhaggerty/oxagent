// Tests for the streaming chat client + markdown renderer. Covers the state-
// machine transitions (thinking → streaming → done/error/stopped), the
// markdown code-block surface with copy button, and the error category mapping.
// Uses a fake invoke + channel emitter so the Tauri IPC layer is mocked.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state, parse, invokeMock } from "./_harness.js";
import { dismissStreamError, resetStreamRenderForTest } from "../state/streaming.js";
import { markLiveTraceOpen } from "../state/live-trace-open.js";
import { resetLiveMarkdownForTest } from "../lib/live-markdown.js";
import { setRenderCallback } from "../state/render-scheduling.js";

// The Channel captured from the invoke mock, so tests can emit synthetic
// ActivityStreamEvents into the streaming client via channel.onmessage. A
// deferred promise lets tests control when the stream "compleves" so mid-stream
// state is inspectable.
let channel = null;
let resolveInvoke = null;

beforeEach(() => {
  resetStreamRenderForTest();
  setRenderCallback(null);
  state.streams = {};
  state.sendingSessions = [];
  invokeMock.mockReset();
  invokeMock.mockImplementation((cmd, opts) => {
    if (cmd === "stream_agent_activity") {
      channel = opts?.onEvent;
      return new Promise((r) => { resolveInvoke = r; });
    }
    // gateway_request and other invokes: return empty JSON so loadSession etc.
    // don't throw. The streaming tests don't assert on these.
    return Promise.resolve("{}");
  });
  state.streaming = null;
  state.sendingSessionId = null;
  state.lastUserMessageBySession = {};
  state.selectedSessionId = "s1";
  state.error = null;
  state.sessions = [{ session_id: "s1", title: "Test", message_count: 0 }];
  state.history = [];
  state.historyOffset = 0;
  state.historyTotal = null;
  state.drafts = {};
  state.attachments = [];
  state.messageQueue = {};
  state.editingMessageIndex = null;
  state.fleet = { selected_agent_id: null };
  channel = null;
  resolveInvoke = null;
  nextSequence = 1;
});

afterEach(() => {
  resetStreamRenderForTest();
  setRenderCallback(null);
  state.streams = {};
  state.sendingSessions = [];
  state.streaming = null;
});

// Emit a synthetic ActivityStreamEvent into the captured Channel's onmessage.
// Activity events carry the full AgentActivityEvent as payload; transport
// events (summary, error) carry their own top-level fields. Sequences
// auto-increment because the reducer drops stale/duplicate sequences
// (streaming-order plan Phase 5) — a constant 0 would read as a replay.
let nextSequence = 1;
// The folded rows own the streaming text (F-DP-29): content deltas land here,
// not in the whole-run mirror.
function lastTextRow(s) {
  return s.events.filter((r) => r.kind === "text").pop();
}
function emitActivity(activity, sequence = nextSequence++) {
  channel?.onmessage?.({
    type: "activity",
    payload: { sequence, session_id: "s1", run_id: "r1", activity },
  });
}
function emit(event) {
  channel?.onmessage?.(event);
}

describe("streaming state machine", () => {
  it("enters thinking state on send, before the first delta", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hello");
    // The thinking state should be set synchronously after invoke is called.
    await vi.waitFor(() => expect(state.streaming).not.toBeNull());
    expect(state.streaming.status).toBe("thinking");
    expect(state.streaming.sessionId).toBe("s1");
    expect(state.lastUserMessageBySession.s1).toBe("Hello");
    resolveInvoke();
    await sendPromise;
  });

  it("sends the selected thread agent instead of the global fleet default", async () => {
    state.sessions = [{ session_id: "s1", title: "Test", message_count: 0, agent_id: "deepseek-flash" }];
    state.fleet = { selected_agent_id: "deepseek-pro" };
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Use Flash");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    const body = JSON.parse(invokeMock.mock.calls.find(([cmd]) => cmd === "stream_agent_activity")[1].body);
    expect(body.agent).toBe("deepseek-flash");

    emitActivity({ type: "run_completed", status: "completed", content: "ok", reasoning: null, error: null });
    resolveInvoke();
    await sendPromise;
  });

  it("transitions thinking → streaming on first content delta, accumulating content", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(state.streaming).not.toBeNull());

    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    emitActivity({ type: "content_delta", delta: "Hel", accumulated: "Hel" });
    expect(state.streaming.status).toBe("streaming");
    // The folded rows own the text (F-DP-29) — the whole-run mirror stays
    // empty until the terminal frame.
    expect(state.streaming.events.filter((r) => r.kind === "text").pop().text).toBe("Hel");

    emitActivity({ type: "content_delta", delta: "lo", accumulated: "Hello" }, 2);
    expect(state.streaming.events.filter((r) => r.kind === "text").pop().text).toBe("Hello");

    resolveInvoke();
    await sendPromise;
  });

  it("applies an offloaded (worker) reparse when it lands", async () => {
    // The real webview parses live rows in a Web Worker; the test DOM has no
    // Worker, so this stubs one to prove the reducer's async contract: the
    // parse lands when the worker answers, the row clears its dirty flag,
    // and a delta render is scheduled.
    class StubWorker {
      postMessage(msg) {
        queueMicrotask(() => this.onmessage({ data: { id: msg.id, html: `<p>W:${msg.text}</p>` } }));
      }
      terminate() {}
    }
    global.Worker = StubWorker;
    resetLiveMarkdownForTest();
    try {
      const { streamSend } = await import("../state/streaming.js");
      const sendPromise = streamSend("Hi");
      await vi.waitFor(() => expect(channel).not.toBeUndefined());

      emitActivity({ type: "content_delta", delta: "Hel", accumulated: "Hel" });
      const row = state.streaming.events.filter((r) => r.kind === "text").pop();
      await vi.waitFor(() => expect(row.parsedText).toBe("<p>W:Hel</p>"));
      expect(row.textDirty).toBe(false);

      resolveInvoke();
      await sendPromise;
    } finally {
      delete global.Worker;
      resetLiveMarkdownForTest();
    }
  });

  it("renders a GFM table during streaming and force-parses the final table", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Compare them");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    const partial = [
      "| Profile | Best fit |",
      "| --- | --- |",
      "| Fast | Small edits |",
    ].join("\n");
    emitActivity({ type: "content_delta", delta: partial, accumulated: partial });
    const row = state.streaming.events.filter((r) => r.kind === "text").pop();
    expect(row.parsedText).toContain("markdown-table-scroll");
    expect(row.parsedText).toContain("<th>Profile</th>");

    const complete = `${partial}\n| Deep | Repository changes |`;
    emitActivity({
      type: "run_completed",
      status: "completed",
      content: complete,
      reasoning: null,
      error: null,
    });
    // The terminal frame seals the streamed segments into one final row parsed
    // from the complete content — the persisted transcript's exact view.
    const finalRow = state.streaming.events.filter((r) => r.kind === "text").pop();
    expect(finalRow.parsedText).toContain("Repository changes");
    expect(finalRow.parsedText).toContain("markdown-table-scroll");

    resolveInvoke();
    await sendPromise;
  });

  it("accumulates reasoning deltas and sets reasoning status", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    emitActivity({ type: "reasoning_delta", delta: "checking", accumulated: "checking" });
    expect(state.streaming.status).toBe("reasoning");
    expect(state.streaming.reasoning).toBe("checking");
    // A COLLAPSED live trace mounts no body, so its row is not parsed while
    // closed — parsing invisible HTML every throttle window was the
    // main-thread burn behind choppy fast thought streams. The summary
    // preview renders from the raw text; the row stays dirty…
    const reasoningRow = state.streaming.events.filter((r) => r.kind === "reasoning").pop();
    expect(reasoningRow.textDirty).toBe(true);
    expect(reasoningRow.parsed).toBe("");
    // …and parses once the operator expands the trace (actions.js records the
    // expansion) and the reparse cadence covers open traces — the trailing
    // edge of the throttle lands it shortly after the next delta.
    markLiveTraceOpen(reasoningRow.traceKey);
    emitActivity({ type: "reasoning_delta", delta: " more", accumulated: "checking more" });
    await vi.waitFor(() => expect(reasoningRow.parsed).toContain("checking"));
    expect(reasoningRow.textDirty).toBe(false);

    resolveInvoke();
    await sendPromise;
  });

  it("guards against a double-send before the first await lands", async () => {
    // Regression: between the submit click and state.streaming / sendingSessionId
    // being set (after the session-auto-create await), a fast second streamSend
    // re-entered and kicked off a duplicate stream. The synchronous `submitting`
    // latch must bounce the second call before any await.
    const { streamSend } = await import("../state/streaming.js");
    const firstPromise = streamSend("First");
    // No await — fire a second send synchronously, before the first resolves.
    streamSend("Second");
    await vi.waitFor(() => expect(state.streaming).not.toBeNull());
    expect(state.lastUserMessageBySession.s1).toBe("First");
    // The second send bounced: it set state.error instead of overwriting the
    // first send's message.
    expect(state.error).toMatch(/stop the current response/i);

    resolveInvoke();
    await firstPromise;
  });

  it("appends deltas after a bounded accumulated snapshot", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    emitActivity({ type: "content_delta", delta: "a", accumulated: "a" });
    emitActivity({
      type: "content_delta",
      delta: "b",
      accumulated: "a",
      accumulated_truncated: true,
    }, 2);
    emitActivity({
      type: "content_delta",
      delta: "c",
      accumulated: "a",
      accumulated_truncated: true,
    }, 3);
    expect(lastTextRow(state.streaming).text).toBe("abc");

    resolveInvoke();
    await sendPromise;
  });

  it("tracks tool started and tool completed with duration", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    emitActivity({ type: "tool_started", tool_call_id: "c1", tool_name: "read", summary: "Reading src/lib.rs" });
    expect(state.streaming.status).toBe("executing");
    expect(state.streaming.activeTool.summary).toBe("Reading src/lib.rs");

    emitActivity({ type: "tool_completed", tool_call_id: "c1", tool_name: "read", summary: "Reading src/lib.rs", success: true, duration_ms: 42 }, 2);
    expect(state.streaming.activeTool).toBeNull();
    expect(state.streaming.toolTimeline).toHaveLength(1);
    expect(state.streaming.toolTimeline[0].success).toBe(true);
    expect(state.streaming.toolTimeline[0].durationMs).toBe(42);

    resolveInvoke();
    await sendPromise;
  });

  it("shows pending approval and clears it on resolution", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    emitActivity({ type: "approval_requested", approval_id: "a1", tool_call_id: "c1", tool_name: "process_exec", preview: "cargo check" });
    expect(state.streaming.pendingApproval.preview).toBe("cargo check");

    emitActivity({ type: "approval_resolved", approval_id: "a1", approved: true }, 2);
    expect(state.streaming.pendingApproval).toBeNull();

    resolveInvoke();
    await sendPromise;
  });

  it("keeps every approval of a question batch, resolving each independently", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    // The question tool's N-question ask emits one activity per approval.
    emitActivity({ type: "approval_requested", approval_id: "q1", tool_call_id: "c1", tool_name: "question", preview: "Approve moving the cache?", reason: "q1" });
    emitActivity({ type: "approval_requested", approval_id: "q2", tool_call_id: "c2", tool_name: "question", preview: "Approve the refactor order?", reason: "q2" });
    // Both cards are pending; the singular mirror is the most recent.
    expect(state.streaming.pendingApprovals).toHaveLength(2);
    expect(state.streaming.pendingApprovals[0].approvalId).toBe("q1");
    expect(state.streaming.pendingApprovals[1].approvalId).toBe("q2");
    expect(state.streaming.pendingApproval.approvalId).toBe("q2");

    // Resolving ONE drops only that card; the other stays up.
    emitActivity({ type: "approval_resolved", approval_id: "q1", approved: true }, 3);
    expect(state.streaming.pendingApprovals).toHaveLength(1);
    expect(state.streaming.pendingApprovals[0].approvalId).toBe("q2");
    expect(state.streaming.pendingApproval.approvalId).toBe("q2");

    emitActivity({ type: "approval_resolved", approval_id: "q2", approved: true }, 4);
    expect(state.streaming.pendingApprovals).toHaveLength(0);
    expect(state.streaming.pendingApproval).toBeNull();

    resolveInvoke();
    await sendPromise;
  });

  it("dedups a re-emitted approval activity", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    emitActivity({ type: "approval_requested", approval_id: "q1", tool_call_id: "c1", tool_name: "question", preview: "Q", reason: "q" });
    emitActivity({ type: "approval_requested", approval_id: "q1", tool_call_id: "c1", tool_name: "question", preview: "Q", reason: "q" });
    expect(state.streaming.pendingApprovals).toHaveLength(1);

    resolveInvoke();
    await sendPromise;
  });

  it("transitions to done on run_completed (completed) and finalizes", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Test");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    emitActivity({ type: "content_delta", delta: "ok", accumulated: "ok" });
    emitActivity({ type: "run_completed", status: "completed", content: "ok", reasoning: null, error: null }, 2);
    expect(state.streaming.status).toBe("done");
    expect(state.streaming.content).toBe("ok");

    resolveInvoke();
    await sendPromise;
    // sendingSessionId cleared on terminal.
    expect(state.sendingSessionId).toBeNull();
  });

  it("transitions to error on transport error with category, keeps partial content", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Test");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    emitActivity({ type: "content_delta", delta: "partial", accumulated: "partial" });
    emit({ type: "error", message: "HTTP 429", category: "rate_limit" });
    expect(state.streaming.status).toBe("error");
    expect(state.streaming.error.category).toBe("rate_limit");
    // The partial text survives in its row (F-DP-29: no whole-run mirror
    // mid-run; a transport error carries no terminal content frame).
    expect(lastTextRow(state.streaming).text).toBe("partial");

    resolveInvoke();
    await sendPromise;
  });

  it("restores the draft on a network error event before any content (soak F10)", async () => {
    const { streamSend, streamError } = await import("../state/streaming.js");
    const sendPromise = streamSend("Words that must not be swallowed");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    // The shell and the web harness both surface an unreachable gateway as an
    // error EVENT with category "network" — not an invoke rejection.
    emit({ type: "error", message: "Gateway returned 500", category: "network" });
    resolveInvoke();
    await sendPromise;

    // The draft was cleared optimistically at dispatch; the transport failure
    // must put the words back (the F10 silent-loss regression).
    expect(state.drafts.s1).toBe("Words that must not be swallowed");
    // And the error must be durable: no gateway run record exists, so the
    // card is the only surface that survives a reload. Durability kicks in
    // once the terminal frame clears (~50 ms).
    await new Promise((r) => setTimeout(r, 60));
    expect(streamError()?.durable).toBe(true);
    expect(streamError()?.category).toBe("network");

    dismissStreamError("s1");
    expect(streamError()).toBeNull();
  });

  it("does not restore the draft when content already streamed before the error", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Partially answered");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    emitActivity({ type: "content_delta", delta: "partial", accumulated: "partial" });
    emit({ type: "error", message: "Gateway returned 500", category: "network" });
    resolveInvoke();
    await sendPromise;

    // A partially-answered exchange must not be re-sent wholesale.
    expect(state.drafts.s1 ?? "").toBe("");
  });

  it("does not clobber a replacement draft typed during the failed send", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("First attempt");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    state.drafts.s1 = "replacement the user typed";
    emit({ type: "error", message: "Gateway returned 500", category: "network" });
    resolveInvoke();
    await sendPromise;

    expect(state.drafts.s1).toBe("replacement the user typed");
  });

  it("transitions to error on run_completed (llm_error)", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Test");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    emitActivity({ type: "run_completed", status: "llm_error", content: "", reasoning: null, error: "rate limited" });
    expect(state.streaming.status).toBe("error");
    expect(state.streaming.error.message).toBe("rate limited");

    resolveInvoke();
    await sendPromise;
  });

  it("transitions to stopped on run_completed (cancelled), keeping partial text", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Test");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    emitActivity({ type: "content_delta", delta: "half", accumulated: "half" });
    emitActivity({ type: "run_completed", status: "cancelled", content: "half", reasoning: null, error: null }, 2);
    expect(state.streaming.status).toBe("stopped");
    expect(state.streaming.content).toBe("half");

    resolveInvoke();
    await sendPromise;
  });

  it("serializes an edit target into the resend request", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("replacement", [], { editMessageIndex: 2 });
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    const body = JSON.parse(invokeMock.mock.calls.find(([cmd]) => cmd === "stream_agent_activity")[1].body);
    expect(body.message).toBe("replacement");
    expect(body.edit_message_index).toBe(2);

    emitActivity({ type: "run_completed", status: "completed", content: "ok", reasoning: null, error: null });
    resolveInvoke();
    await sendPromise;
  });

  it("regenerates the previous prompt in place — same prompt, edit target, one answer", async () => {
    // The regenerate icon on the newest answer re-runs THAT turn's prompt as
    // an edit (`edit_message_index` truncates the stale answer), so the
    // transcript keeps one user bubble and swaps in one fresh answer instead
    // of appending a duplicate exchange.
    state.history = [
      { id: 1, role: "user", content: "first ask", timestamp: "2026-09-20T12:00:00Z" },
      { id: 2, role: "assistant", content: "first answer", timestamp: "2026-09-20T12:00:01Z" },
      { id: 3, role: "user", content: "second ask", timestamp: "2026-09-20T12:00:02Z", attachments: [{ path: "/tmp/a.png" }] },
      { id: 4, role: "assistant", content: "second answer", timestamp: "2026-09-20T12:00:03Z" },
    ];
    state.historyTotal = 4;
    const { regenerateAnswer } = await import("../state/streaming.js");
    const pending = regenerateAnswer(3);
    await vi.waitFor(() =>
      expect(invokeMock.mock.calls.some(([cmd]) => cmd === "stream_agent_activity")).toBe(true),
    );

    const body = JSON.parse(invokeMock.mock.calls.find(([cmd]) => cmd === "stream_agent_activity")[1].body);
    expect(body.message).toBe("second ask");
    expect(body.edit_message_index).toBe(2);
    expect(body.attachments).toEqual([{ path: "/tmp/a.png", text_excerpt: null }]);
    // The live transcript swaps the edited turn in place from the first frame.
    expect(state.streaming.editMessageIndex).toBe(2);
    expect(state.streaming.editedMessage.content).toBe("second ask");

    emitActivity({ type: "run_completed", status: "completed", content: "fresh answer", reasoning: null, error: null });
    resolveInvoke();
    await pending;
  });

  it("resolves the regenerate prompt against the window's absolute offset", async () => {
    state.historyOffset = 20;
    state.historyTotal = 22;
    state.history = [
      { id: 21, role: "user", content: "older prompt", timestamp: "2026-09-20T12:00:00Z" },
      { id: 22, role: "assistant", content: "older answer", timestamp: "2026-09-20T12:00:01Z" },
    ];
    const { regenerateAnswer } = await import("../state/streaming.js");
    const pending = regenerateAnswer(21);
    await vi.waitFor(() =>
      expect(invokeMock.mock.calls.some(([cmd]) => cmd === "stream_agent_activity")).toBe(true),
    );

    const body = JSON.parse(invokeMock.mock.calls.find(([cmd]) => cmd === "stream_agent_activity")[1].body);
    expect(body.message).toBe("older prompt");
    expect(body.edit_message_index).toBe(20);

    emitActivity({ type: "run_completed", status: "completed", content: "ok", reasoning: null, error: null });
    resolveInvoke();
    await pending;
  });

  it("falls back to the durable scan when the prompt sits above the loaded window", async () => {
    state.historyOffset = 40;
    state.historyTotal = 41;
    state.history = [{ id: 41, role: "assistant", content: "answer", timestamp: "2026-09-20T12:00:03Z" }];
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "stream_agent_activity") {
        channel = opts?.onEvent;
        return new Promise((r) => { resolveInvoke = r; });
      }
      if (cmd === "gateway_request" && String(opts?.path || "").includes("/history")) {
        return Promise.resolve({
          status: 200,
          body: JSON.stringify({
            history: [
              { id: 6, role: "user", content: "buried prompt", timestamp: "2026-09-20T12:00:00Z" },
              { id: 7, role: "assistant", content: "answer", timestamp: "2026-09-20T12:00:01Z" },
            ],
            history_total: 41,
            history_offset: 5,
          }),
        });
      }
      return Promise.resolve("{}");
    });
    const { regenerateAnswer } = await import("../state/streaming.js");
    const pending = regenerateAnswer(40);
    await vi.waitFor(() =>
      expect(invokeMock.mock.calls.some(([cmd]) => cmd === "stream_agent_activity")).toBe(true),
    );

    const body = JSON.parse(invokeMock.mock.calls.find(([cmd]) => cmd === "stream_agent_activity")[1].body);
    expect(body.message).toBe("buried prompt");
    expect(body.edit_message_index).toBe(5);

    emitActivity({ type: "run_completed", status: "completed", content: "ok", reasoning: null, error: null });
    resolveInvoke();
    await pending;
  });

  it("queues a message without announcing it, replacing the queued draft", async () => {
    // ONE queued draft per session: the queued words stay in the composer
    // under the queue highlight, so queuing again replaces them — a second
    // entry would be a second copy of text the operator can already see and
    // edit. No toast on top of that either; the composer is the receipt.
    // No live stream needed: this is the queue's own contract.
    const { queueMessage } = await import("../state/streaming.js");
    state.toasts = [];
    state.messageQueue = { s1: [] };
    expect(queueMessage("ordinary follow-up", [], "queued", "s1")).toBeTruthy();
    expect(queueMessage("correct this now", [], "steer", "s1")).toBeTruthy();
    expect(state.messageQueue.s1).toHaveLength(1);
    expect(state.messageQueue.s1[0].message).toBe("correct this now");
    expect(state.messageQueue.s1[0].kind).toBe("steer");
    // Zero popups.
    expect(state.toasts).toEqual([]);
    state.messageQueue = {};
  });

  it("drains the queued draft and hands the composer back empty", async () => {
    const { streamSend, queueMessage } = await import("../state/streaming.js");
    const firstSend = streamSend("first");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    state.drafts.s1 = "the queued draft";
    expect(queueMessage("the queued draft")).toBeTruthy();

    emitActivity({ type: "run_completed", status: "completed", content: "done", reasoning: null, error: null });
    resolveInvoke();
    await firstSend;
    await vi.waitFor(() => expect(invokeMock.mock.calls.filter(([cmd]) => cmd === "stream_agent_activity")).toHaveLength(2));

    const streamCalls = invokeMock.mock.calls.filter(([cmd]) => cmd === "stream_agent_activity");
    // The queued words — the ones the operator is still looking at in the
    // composer — are what the drain sends, and the box empties with them.
    expect(JSON.parse(streamCalls[1][1].body).message).toBe("the queued draft");
    expect(state.drafts.s1).toBe("");
    expect(state.messageQueue.s1).toHaveLength(0);
    // Complete the drain's own send: without a terminal frame the queued
    // stream hangs with the submitting latch set, bouncing every later test's
    // streamSend.
    emitActivity({ type: "run_completed", status: "completed", content: "queued", reasoning: null, error: null });
    resolveInvoke();
    await vi.waitFor(() => expect(state.streaming).toBeNull());
  });
});

describe("markdown rendering", () => {
  it("renders bold, headings, lists, and inline code", async () => {
    const { renderMarkdown } = await import("../lib/markdown.js");
    const html = renderMarkdown("# Title\n\n**bold** and `code`\n\n- item 1\n- item 2");
    expect(html).toContain("<h1>Title</h1>");
    expect(html).toContain("<strong>bold</strong>");
    expect(html).toContain("<code>code</code>");
    expect(html).toContain("<li>item 1</li>");
  });

  it("wraps fenced code blocks in a code-block surface with language label + copy button", async () => {
    const { renderMarkdown } = await import("../lib/markdown.js");
    const html = renderMarkdown("```rust\nfn main() {}\n```");
    expect(html).toContain('class="code-block"');
    expect(html).toContain('class="code-lang">rust');
    expect(html).toContain('data-action="copy-code"');
    expect(html).toContain("data-code=");
  });

  it("renders GFM tables inside a keyboard-scrollable table surface", async () => {
    const { renderMarkdown } = await import("../lib/markdown.js");
    const html = renderMarkdown([
      "| Profile | Best fit | Tradeoff |",
      "| :--- | :--- | ---: |",
      "| Fast | Tight edit loops | Less reasoning headroom |",
      "| Deep | Repository changes | Higher latency |",
    ].join("\n"));
    const node = parse(html);
    const surface = node.querySelector(".markdown-table-scroll");

    expect(surface).not.toBeNull();
    expect(surface.getAttribute("role")).toBe("region");
    expect(surface.getAttribute("tabindex")).toBe("0");
    expect(surface.querySelectorAll("thead th")).toHaveLength(3);
    expect(surface.querySelectorAll("tbody tr")).toHaveLength(2);
    expect(surface.textContent).toContain("Higher latency");
  });

  it("renders common rich model output beyond headings and code", async () => {
    const { renderMarkdown } = await import("../lib/markdown.js");
    const html = renderMarkdown([
      "~~obsolete~~",
      "",
      "- [x] verified",
      "- [ ] pending",
      "",
      "![diagram](https://example.com/diagram.png)",
      "",
      "<details><summary>Evidence</summary><kbd>Cmd</kbd></details>",
    ].join("\n"));
    const node = parse(html);

    expect(node.querySelector("del")?.textContent).toBe("obsolete");
    expect(node.querySelectorAll('input[type="checkbox"]')).toHaveLength(2);
    expect(node.querySelector('input[type="checkbox"]')?.checked).toBe(true);
    expect(node.querySelector("img")?.getAttribute("src"))
      .toBe("https://example.com/diagram.png");
    expect(node.querySelector("details summary")?.textContent).toBe("Evidence");
    expect(node.querySelector("kbd")?.textContent).toBe("Cmd");
  });

  it("ships visible, bounded table styles instead of browser defaults", () => {
    const { readFileSync } = require("node:fs");
    const { join } = require("node:path");
    const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
    const surface = css.match(/\.markdown-table-scroll \{([^}]*)\}/);
    const cells = css.match(
      /\.markdown-table-scroll th, \.markdown-table-scroll td \{([^}]*)\}/,
    );

    expect(surface).not.toBeNull();
    expect(surface[1]).toMatch(/overflow-x:\s*auto/);
    expect(surface[1]).toMatch(/border:\s*1px solid var\(--border\)/);
    expect(cells).not.toBeNull();
    expect(cells[1]).toMatch(/padding:/);
    expect(cells[1]).toMatch(/border-bottom:/);
  });

  it("strips script tags and inline event handlers (XSS defense)", async () => {
    const { renderMarkdown } = await import("../lib/markdown.js");
    const html = renderMarkdown('<script>alert(1)</script>\n\n<img src=x onerror="alert(1)">');
    expect(html).not.toContain("<script");
    expect(html).not.toContain("onerror=");
  });

  it("neutralizes dangerous URL schemes (javascript:/data:/vbscript:) in links", async () => {
    // Skill bodies are imported from arbitrary directories (untrusted), so the
    // markdown renderer must not emit an executable javascript:/data: href.
    // The link is rewritten to a harmless "#" fragment; safe schemes survive.
    const { renderMarkdown } = await import("../lib/markdown.js");
    const html = renderMarkdown('[click](javascript:alert(1)) [data](data:text/html;base64,PHNjcmlwdD4=) [safe](https://example.com) [rel](/docs)');
    expect(html).not.toContain('href="javascript:');
    expect(html).not.toContain('javascript:alert');
    expect(html).not.toContain('data:text/html');
    expect(html).toContain('href="https://example.com"');
    expect(html).toContain('href="/docs"');
    expect(html).toContain('href="#"');
  });

  it("keeps raster data:image inline sources (trusted inline-images path)", async () => {
    // The app advertises inline images; model output may carry data:image/png
    // in <img src>. The sanitizer must allow raster data:image (non-executable)
    // while still blocking executable data:text/html.
    const { renderMarkdown } = await import("../lib/markdown.js");
    const img = '<img src="data:image/png;base64,iVBORw0KGgo=" alt="inline">';
    const html = renderMarkdown(img);
    expect(html).toContain('src="data:image/png;base64,iVBORw0KGgo="');
    const blocked = renderMarkdown('<img src="data:text/html;base64,PHNjcmlwdD4=" alt="x">');
    expect(blocked).not.toContain("data:text/html");
  });

  it("handles empty input gracefully", async () => {
    const { renderMarkdown } = await import("../lib/markdown.js");
    expect(renderMarkdown("")).toBe("");
    expect(renderMarkdown(null)).toBe("");
    expect(renderMarkdown("   ")).toBe("");
  });
});

describe("copy-code button", () => {
  it("writes code to the clipboard and sustains Copied feedback", async () => {
    // The "Copied" feedback is re-applied on every animation frame so it
    // survives the morphdom re-renders that fire at ~12Hz during streaming
    // (which would otherwise revert the text node within ~80ms).
    const { copyCodeFromButton } = await import("../lib/markdown.js");
    const writeText = vi.fn().mockResolvedValue(undefined);
    // navigator.clipboard is read-only in happy-dom; define it explicitly.
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });

    const btn = document.createElement("button");
    btn.dataset.code = encodeURIComponent("fn main() {}");
    btn.textContent = "Copy";
    document.body.appendChild(btn);

    const ok = await copyCodeFromButton(btn);
    expect(ok).toBe(true);
    expect(writeText).toHaveBeenCalledWith("fn main() {}");
    // The feedback is applied synchronously (the first rAF callback fires on
    // the next frame, but the fallback setTimeout also sets it). Wait a tick.
    await new Promise((r) => setTimeout(r, 50));
    expect(btn.textContent).toBe("Copied");
    expect(btn.classList.contains("copied")).toBe(true);

    // After the 1.5s window the label reverts.
    await new Promise((r) => setTimeout(r, 1600));
    expect(btn.textContent).toBe("Copy");
    btn.remove();
  });
});

describe("error category mapping", () => {
  it("maps categories to human-readable messages", async () => {
    // The mapping lives in render/chat.js's inlineError. We test via the
    // transcript render with a set streaming error state.
    const { renderChat } = await import("../render.js");
    const { chat } = await import("../state.js");
    state.streaming = {
      sessionId: "s1",
      status: "error",
      content: "",
      error: { message: "raw", category: "rate_limit" },
    };
    state.centerTab = "chat";
    renderChat();
    const list = chat.querySelector(".message-list");
    expect(list.innerHTML).toContain("Rate limited");
    expect(list.innerHTML).toContain("Retry");
  });
});

describe("dropped-stream recovery", () => {
  // NOTE: the streamSend-drop guard test lives in its own file
  // (streaming-drop.test.js): the "drains queued messages" test above leaves a
  // drain stream pending indefinitely, which wedges the module-level submit
  // latch — a clean streamSend needs a fresh module registry.

  it("interrupts the running turn instead of launching a swarm when a stream is live", async () => {
    // The mode segmented control stays live mid-stream; submitting must never
    // launch a swarm/router under the running turn (which a mode-first
    // dispatch would do) — the submit interrupts the live turn and queues the
    // draft for the terminal drain.
    const { submits } = await import("../actions/sessions.js");
    state.composerMode = { s1: "swarm" };
    state.streaming = { sessionId: "s1", status: "streaming", content: "" };
    state.sendingSessionId = "s1";
    state.messageQueue = {};
    state.editingMessageIndex = null;
    submits["send-message"]({ data: { message: "decompose this" } });
    expect(invokeMock.mock.calls.some(([cmd, args]) =>
      cmd === "gateway_request"
      && String(args?.path || "").endsWith("/oxloop/cancel"))).toBe(true);
    expect(state.messageQueue.s1 ?? []).toHaveLength(1);
    expect(state.messageQueue.s1[0].message).toBe("decompose this");
    expect(state.error).toBeNull();
  });
});

describe("streaming session hygiene — state.streaming belongs to one session", () => {
  // A background run on session A keeps writing onto state.streaming while the
  // user views session B. Every surface that reads state.streaming must confirm
  // it's for the viewed session, or it leaks A's data onto B.

  it("does not render the approval floater for a run on a different session", async () => {
    const { renderChat } = await import("../render.js");
    const { chat } = await import("../state.js");
    // Run on s1, viewer on s2.
    state.sessions = [
      { session_id: "s1", title: "A", message_count: 0 },
      { session_id: "s2", title: "B", message_count: 0 },
    ];
    state.selectedSessionId = "s2";
    state.centerTab = "chat";
    state.streaming = {
      sessionId: "s1",
      status: "executing",
      pendingApproval: { toolName: "process_exec", preview: "rm -rf /tmp", approvalId: "a1" },
    };
    renderChat();
    // The floater must not appear above s2's composer — it carries s1's tool
    // and s1's approvalId, so Approve/Deny would act on the wrong session.
    expect(chat.querySelector(".approval-floater")).toBeNull();
  });

  it("renders the approval floater when the run IS on the viewed session", async () => {
    const { renderChat } = await import("../render.js");
    const { chat } = await import("../state.js");
    state.sessions = [{ session_id: "s1", title: "A", message_count: 0 }];
    state.selectedSessionId = "s1";
    state.centerTab = "chat";
    state.streaming = {
      sessionId: "s1",
      status: "executing",
      pendingApproval: { toolName: "process_exec", preview: "cargo check", approvalId: "a1" },
    };
    renderChat();
    const floater = chat.querySelector(".approval-floater");
    expect(floater).not.toBeNull();
    expect(floater.textContent).toContain("cargo check");
  });
});

describe("markdown cache — streaming partials don't evict persisted renderings", () => {
  it("bypasses the LRU cache when called with { cache: false }", async () => {
    const { renderMarkdown, getCacheSize } = await import("../lib/markdown.js");
    // Not exported by default — probe via behavior. Render a persisted message
    // and confirm it's cached, then render a streaming partial uncached and
    // confirm the cached entry is still a hit.
    const before = getCacheSize();
    const persisted = renderMarkdown("# Persisted\n\nHello");
    expect(getCacheSize()).toBe(before + 1);

    // Re-render the same persisted text — cache hit (size unchanged).
    renderMarkdown("# Persisted\n\nHello");
    expect(getCacheSize()).toBe(before + 1);

    // Streaming partial with cache: false must NOT add to the cache.
    const streamingBefore = getCacheSize();
    renderMarkdown("# Streaming partial that changes every token…", { cache: false });
    expect(getCacheSize()).toBe(streamingBefore);

    // The persisted entry is still cached and still a hit.
    expect(renderMarkdown("# Persisted\n\nHello")).toBe(persisted);
  });

  it("still caches by default (the persisted-message path)", async () => {
    const { renderMarkdown, getCacheSize } = await import("../lib/markdown.js");
    const before = getCacheSize();
    renderMarkdown("# A persisted assistant reply\n\nbody");
    expect(getCacheSize()).toBe(before + 1);
  });
});

describe("durable client-side errors — the card survives the reload", () => {
  beforeEach(async () => {
    // The "drains queued messages" test leaves a queued message whose drain
    // fires a second streamSend on a macrotask after the test returns —
    // it would set the submitting latch and bounce our sends. Empty the queue
    // first so the drain has nothing to launch, then settle the drain tick.
    state.messageQueue = {};
    state.sendingSessionId = null;
    await new Promise((resolve) => setTimeout(resolve, 0));
    // Reset the module-level store between tests (the store persists across
    // tests in the same file otherwise).
    dismissStreamError("s1");
  });

  it("keeps a dropped-stream error visible after streaming clears (durable)", async () => {
    const { streamSend, streamError } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(state.streaming).not.toBeNull());
    emitActivity({ type: "content_delta", delta: "par", accumulated: "par" });
    // The invoke resolves WITHOUT a terminal event → the dropped path fires.
    resolveInvoke();
    await sendPromise;
    await vi.waitFor(() => expect(state.streaming?.status).toBe("error"));
    expect(state.streaming.error.category).toBe("dropped");
    // Wait out finalizeStream's delayed clear (the history reload), then the
    // error must persist: no gateway run record exists for the banner.
    await vi.waitFor(() => expect(state.streaming).toBeNull());
    const err = streamError();
    expect(err).not.toBeNull();
    expect(err.category).toBe("dropped");
    expect(err.durable).toBe(true);
  });

  it("keeps an invoke-rejection (unknown) error after streaming clears", async () => {
    invokeMock.mockRejectedValueOnce(new Error("boom"));
    const { streamSend, streamError } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await sendPromise;
    await vi.waitFor(() => expect(state.streaming?.status).toBe("error"));
    expect(state.streaming.error.category).toBe("unknown");
    await vi.waitFor(() => expect(state.streaming).toBeNull());
    expect(streamError()?.durable).toBe(true);
  });

  it("does NOT persist transport errors (rate_limit) — the run banner covers those", async () => {
    const { streamSend, streamError } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(state.streaming).not.toBeNull());
    emit({ type: "error", message: "HTTP 429", category: "rate_limit" });
    await vi.waitFor(() => expect(state.streaming?.status).toBe("error"));
    expect(state.streaming.error.category).toBe("rate_limit");
    resolveInvoke();
    await sendPromise;
    await vi.waitFor(() => expect(state.streaming).toBeNull());
    expect(streamError()).toBeNull();
  });

  it("a new send clears the stored error", async () => {
    const { streamSend, streamError, dismissStreamError } = await import("../state/streaming.js");
    invokeMock.mockRejectedValueOnce(new Error("boom"));
    const first = streamSend("Hi");
    await first;
    await vi.waitFor(() => expect(state.streaming).toBeNull());
    expect(streamError()).not.toBeNull();
    // Second send starts a fresh turn → the stored error clears.
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "stream_agent_activity") {
        channel = opts?.onEvent;
        return new Promise((r) => { resolveInvoke = r; });
      }
      return Promise.resolve("{}");
    });
    const second = streamSend("Again");
    // Wait for the SECOND invoke to run — state.streaming is set synchronously
    // before the invoke, so it alone can't prove the channel is wired; emitting
    // a terminal event into the stale channel would let the dropped path fire.
    await vi.waitFor(() => expect(invokeMock.mock.calls.filter(([cmd]) => cmd === "stream_agent_activity")).toHaveLength(2));
    // Finish the second turn NORMALLY (a terminal event) so it doesn't store
    // a fresh client error — the assertion is that the new send cleared the
    // OLD stored error, not that failures can't re-store.
    emitActivity({ type: "run_completed", status: "completed", content: "ok", reasoning: null, error: null });
    resolveInvoke();
    await second;
    state.streaming = null;
    expect(streamError()).toBeNull();
    dismissStreamError("s1");
  });
});

describe("streaming render pacing", () => {
  it("caps stream-driven renders at ~10fps instead of one per animation frame", async () => {
    // The flicker/click-race guard: a delta burst must not schedule a full-panel
    // render per animation frame (~60fps). The markdown reparse is already
    // capped at ~12Hz, so the extra frames only churn the DOM. Stream-driven
    // renders are spaced ~100ms apart; forced renders (this send's
    // status flip) bypass the cap.
    const { streamSend } = await import("../state/streaming.js");
    let renders = 0;
    setRenderCallback(() => { renders += 1; });
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    await vi.waitFor(() => expect(renders).toBeGreaterThanOrEqual(1));
    const afterSend = renders;
    for (let i = 0; i < 40; i += 1) {
      emitActivity({ type: "content_delta", delta: "x", accumulated: `x${i}` }, i + 1);
    }
    // State is current regardless of render pacing — pacing only gates paints.
    expect(lastTextRow(state.streaming).text).toBe("x39");
    // ~250ms of wall clock fits at most the first (0ms-wait) frame plus two
    // spaced frames (~100ms, ~200ms). A busy runner only delays frames further,
    // so the upper bound stays safe.
    await new Promise((r) => setTimeout(r, 250));
    expect(renders - afterSend).toBeLessThanOrEqual(3);
    resolveInvoke();
    await sendPromise;
  });
});

// ── streaming-order plan: chronological rows, sequence hardening, dedupe ──

describe("chronological fold (Phase 2)", () => {
  it("resets to thinking once the last running tool settles — the generation window stays represented (F-DP-11)", async () => {
    const { streamSend, applyStreamActivityPayload } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    let seq = 0;
    const feed = (activity) =>
      applyStreamActivityPayload(state.streaming, {
        sequence: ++seq, session_id: "s1", run_id: "r1", activity,
      });

    feed({ type: "tool_started", tool_call_id: "c1", tool_name: "process_exec", summary: "Running xcodebuild" });
    expect(state.streaming.status).toBe("executing");
    feed({ type: "tool_completed", tool_call_id: "c1", tool_name: "process_exec", summary: "Running xcodebuild", success: true, duration_ms: 4300 });
    // The next model call is in flight until its first delta lands — the
    // stream is live but no tool is. The status must say thinking: stuck
    // "executing" leaves the generation window with no representation (the
    // shimmer needs zero rows, a thinking row needs a reasoning delta), the
    // strip reads a bare "Running" with a restarted elapsed counter, and
    // project rows mislabel the phase.
    expect(state.streaming.status).toBe("thinking");
    expect(state.streaming.activeTool).toBeNull();

    // A parallel call still running keeps "executing"; only the LAST settle
    // opens the generation window.
    feed({ type: "tool_started", tool_call_id: "c2", tool_name: "read", summary: "Reading a" });
    feed({ type: "tool_started", tool_call_id: "c3", tool_name: "grep", summary: "Greping b" });
    feed({ type: "tool_completed", tool_call_id: "c2", tool_name: "read", summary: "Reading a", success: true, duration_ms: 5 });
    expect(state.streaming.status).toBe("executing");
    feed({ type: "tool_completed", tool_call_id: "c3", tool_name: "grep", summary: "Greping b", success: true, duration_ms: 5 });
    expect(state.streaming.status).toBe("thinking");

    resolveInvoke();
    await sendPromise;
  });

  it("folds reason → text → tool → text into rows in arrival order", async () => {
    const { streamSend, applyStreamActivityPayload, freshStreamingState } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    let seq = 0;
    const feed = (activity) =>
      applyStreamActivityPayload(state.streaming, {
        sequence: ++seq, session_id: "s1", run_id: "r1", activity,
      });
    feed({ type: "reasoning_delta", delta: "thinking", accumulated: "thinking" });
    feed({ type: "content_delta", delta: "plan: ", accumulated: "plan: " });
    feed({ type: "tool_started", tool_call_id: "c1", tool_name: "read", summary: "Reading README" });
    feed({ type: "tool_completed", tool_call_id: "c1", tool_name: "read", summary: "Reading README", success: true, duration_ms: 10 });
    feed({ type: "content_delta", delta: "done", accumulated: "plan: done" });

    expect(state.streaming.events.map((r) => r.kind)).toEqual(["reasoning", "text", "tool", "text"]);
    expect(state.streaming.events[3].text).toBe("plan: done");
    resolveInvoke();
    await sendPromise;
  });

  it("seals a closed reasoning row once at the tool boundary, not per delta", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    emitActivity({ type: "reasoning_delta", delta: "pondering", accumulated: "pondering" });
    const row = state.streaming.events.filter((r) => r.kind === "reasoning").pop();
    // The trace is collapsed (nobody expanded it): the reparse cadence skips
    // it — no parse, row stays dirty.
    expect(row.parsed).toBe("");
    expect(row.textDirty).toBe(true);

    // A tool event ends the phase: the boundary seal parses the row exactly
    // once (synchronously, bounded by tool-call count — never per delta) and
    // flags the bubble's row structure for a full patch.
    emitActivity({ type: "tool_started", tool_call_id: "t1", tool_name: "read", summary: "read" });
    expect(row.parsed).toContain("pondering");
    expect(row.textDirty).toBe(false);
    expect(state.streaming.rowsStructureDirty).toBe(true);

    resolveInvoke();
    await sendPromise;
  });

  it("mutates the running tool row in place — a later start never jumps to the top", async () => {
    const { streamSend, applyStreamActivityPayload } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    let seq = 0;
    const feed = (activity) =>
      applyStreamActivityPayload(state.streaming, {
        sequence: ++seq, session_id: "s1", run_id: "r1", activity,
      });
    feed({ type: "tool_started", tool_call_id: "c1", tool_name: "read", summary: "first" });
    feed({ type: "tool_completed", tool_call_id: "c1", tool_name: "read", summary: "first", success: true, duration_ms: 5 });
    feed({ type: "tool_started", tool_call_id: "c2", tool_name: "write", summary: "second" });

    const tools = state.streaming.events.filter((r) => r.kind === "tool");
    expect(tools.map((r) => r.toolCallId)).toEqual(["c1", "c2"]);
    expect(tools[0].done).toBe(true);
    expect(tools[1].done).toBe(false);
    resolveInvoke();
    await sendPromise;
  });

  it("seals text segments into one final row on run_completed", async () => {
    const { streamSend, applyStreamActivityPayload } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    let seq = 0;
    const feed = (activity) =>
      applyStreamActivityPayload(state.streaming, {
        sequence: ++seq, session_id: "s1", run_id: "r1", activity,
      });
    feed({ type: "tool_started", tool_call_id: "c1", tool_name: "read", summary: "read" });
    feed({ type: "content_delta", delta: "partial", accumulated: "partial " });
    feed({ type: "run_completed", status: "completed", content: "the final answer", reasoning: null, error: null });

    const textRows = state.streaming.events.filter((r) => r.kind === "text");
    expect(textRows).toHaveLength(1);
    expect(textRows[0].text).toBe("the final answer");
    resolveInvoke();
    await sendPromise;
  });
});

// ── Rust-shell delta coalescing: merged payloads + the sequence contract ──
// The desktop shell folds consecutive delta frames into one IPC event (16 ms
// hold window); each merged payload keeps the LAST frame's sequence plus a
// `delta_coalesced` count of the frames folded. The reducer must read that
// count when judging gaps — a gap of exactly that size is the fold, not a
// dropped frame.

describe("coalesced deltas (Rust shell fold)", () => {
  const feed = (payload) =>
    emit({ type: "activity", payload });

  it("applies a merged burst without a sequence-gap warning", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const warnSpy = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      const sendPromise = streamSend("Hi");
      await vi.waitFor(() => expect(channel).not.toBeUndefined());
      feed({ sequence: 1, session_id: "s1", run_id: "r1", activity: { type: "content_delta", delta: "Hello", delta_only: true } });
      // The shell folded sequences 2 and 3 into this one payload.
      feed({ sequence: 3, session_id: "s1", run_id: "r1", delta_coalesced: 2, activity: { type: "content_delta", delta: " world", delta_only: true } });

      expect(lastTextRow(state.streaming).text).toBe("Hello world");
      expect(warnSpy).not.toHaveBeenCalled();
      expect(state.streaming.sequenceGapWarned).toBeFalsy();
      resolveInvoke();
      await sendPromise;
    } finally {
      warnSpy.mockRestore();
    }
  });

  it("still warns when the gap exceeds what the fold accounts for", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const warnSpy = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      const sendPromise = streamSend("Hi");
      await vi.waitFor(() => expect(channel).not.toBeUndefined());
      feed({ sequence: 1, session_id: "s1", run_id: "r1", activity: { type: "content_delta", delta: "a", delta_only: true } });
      // Sequence 4 with only one folded frame: frames 2–3 are a real drop.
      feed({ sequence: 4, session_id: "s1", run_id: "r1", delta_coalesced: 1, activity: { type: "content_delta", delta: "b", delta_only: true } });

      expect(lastTextRow(state.streaming).text, "a warned gap still applies the text").toBe("ab");
      expect(warnSpy).toHaveBeenCalledTimes(1);
      expect(state.streaming.sequenceGapWarned).toBe(true);
      resolveInvoke();
      await sendPromise;
    } finally {
      warnSpy.mockRestore();
    }
  });

  it("drops a stale merged payload like any stale frame", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    feed({ sequence: 3, session_id: "s1", run_id: "r1", delta_coalesced: 2, activity: { type: "content_delta", delta: "latest", delta_only: true } });
    feed({ sequence: 2, session_id: "s1", run_id: "r1", delta_coalesced: 1, activity: { type: "content_delta", delta: " STALE", delta_only: true } });

    expect(lastTextRow(state.streaming).text).toBe("latest");
    resolveInvoke();
    await sendPromise;
  });
});

describe("thinking clock — resets per thinking segment", () => {
  // The "thinking… · Ns" label and the settled "thought for Ns" read per-phase
  // row stats (`s.reasoningStats` mirrors the CURRENT phase's stats object).
  // Regression guard: a second thinking phase after a tool call must restart
  // its clock at that phase's first delta — never keep counting from the
  // run's first thinking phase.
  it("restarts the clock for each thinking phase and mirrors the current one", async () => {
    const { streamSend, applyStreamActivityPayload } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    let seq = 0;
    let t = 1_000_000;
    const nowSpy = vi.spyOn(Date, "now").mockImplementation(() => t);
    try {
      const feed = (activity) =>
        applyStreamActivityPayload(state.streaming, {
          sequence: ++seq, session_id: "s1", run_id: "r1", activity,
        });

      feed({ type: "reasoning_delta", delta: "a", accumulated_truncated: true });
      t += 4000;
      feed({ type: "reasoning_delta", delta: "b", accumulated_truncated: true });
      const [phase1] = state.streaming.events.filter((r) => r.kind === "reasoning");
      expect(phase1.stats.startedAt).toBe(1_000_000);
      expect(phase1.stats.lastDeltaAt).toBe(1_004_000);

      feed({ type: "tool_started", tool_call_id: "c1", tool_name: "read", summary: "read" });
      t += 10_000;
      feed({ type: "tool_completed", tool_call_id: "c1", tool_name: "read", summary: "read", success: true, duration_ms: 10_000 });
      t += 20_000;
      feed({ type: "reasoning_delta", delta: "c", accumulated_truncated: true });
      t += 3000;
      feed({ type: "reasoning_delta", delta: "d", accumulated_truncated: true });

      const phases = state.streaming.events.filter((r) => r.kind === "reasoning");
      expect(phases).toHaveLength(2);
      const [, phase2] = phases;
      // The second phase's span is its OWN 3s, not the 37s since the run's
      // first thinking delta.
      expect(phase2.stats.startedAt).toBe(1_034_000);
      expect(phase2.stats.lastDeltaAt - phase2.stats.startedAt).toBe(3000);
      expect(phase1.stats.lastDeltaAt - phase1.stats.startedAt).toBe(4000);
      // The run-level mirror (the live label's source) tracks the CURRENT
      // phase, so the visible counter restarted with it.
      expect(state.streaming.reasoningStats).toBe(phase2.stats);
    } finally {
      nowSpy.mockRestore();
      resolveInvoke();
      await sendPromise;
    }
  });
});

describe("sequence hardening (Phase 5)", () => {
  it("drops stale/duplicate sequences and warns once on a gap", async () => {
    const { freshStreamingState, applyStreamActivityPayload } = await import("../state/streaming.js");
    const s = freshStreamingState("s1");
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const feed = (sequence) =>
      applyStreamActivityPayload(s, {
        sequence, session_id: "s1", run_id: "r1",
        activity: { type: "content_delta", delta: "x", accumulated: "x" },
      });
    feed(1);
    feed(1); // duplicate — dropped
    feed(0); // stale — dropped
    expect(s.lastSequence).toBe(1);
    feed(5); // gap — applied, warns once
    feed(6); // no second warning
    expect(warn).toHaveBeenCalledTimes(1);
    // Contiguous text folds into ONE segment (the accumulated snapshot wins);
    // the point is which events were processed, not how many rows exist.
    expect(s.events.filter((r) => r.kind === "text")).toHaveLength(1);
    expect(s.lastSequence).toBe(6);
    warn.mockRestore();
  });
});

describe("delta-only frames (perf plan W2.6)", () => {
  it("appends the delta when the frame carries no accumulated snapshot", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    // The server marks every frame it reshaped for this client.
    emitActivity({
      type: "content_delta",
      delta: "Hel",
      accumulated: "",
      accumulated_truncated: false,
      delta_only: true,
    });
    emitActivity({
      type: "content_delta",
      delta: "lo",
      accumulated: "",
      accumulated_truncated: false,
      delta_only: true,
    });
    expect(lastTextRow(state.streaming).text).toBe("Hello");

    // A frame WITHOUT the marker still replaces from its snapshot — that is
    // the re-attach stream's shape (or any gateway that ignores the
    // parameter), and it must keep working mid-stream.
    emitActivity({ type: "content_delta", delta: "x", accumulated: "Replaced" });
    expect(lastTextRow(state.streaming).text).toBe("Replaced");

    // And the send path asked for the mode in the first place.
    const streamCall = invokeMock.mock.calls.find(([cmd]) => cmd === "stream_agent_activity");
    expect(String(streamCall[1]?.path || "")).toContain("delta_mode=delta");

    resolveInvoke();
    await sendPromise;
  });
});

describe("run completion invalidates the working-tree diff cache", () => {
  // The Review tab's diff is a snapshot of the working tree. A finished run has
  // probably just written to it, so the cached entries are pre-run views — the
  // panel would otherwise keep showing a diff that quietly lies.
  it("drops the cached diffs when the turn ends", async () => {
    const staleFull = { files: [{ old_path: "src/a.rs", new_path: "src/a.rs", kind: "modified", hunks: [] }] };
    const staleScoped = { files: [] };
    state.projectDiffCache = { __full__: staleFull, "src/b.rs": staleScoped };
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Test");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    emitActivity({ type: "run_completed", status: "completed", content: "ok", reasoning: null, error: null });

    await vi.waitFor(() => {
      // Every scope goes, not just the one on screen — and the re-fetch
      // replaces the displayed entry with a fresh read rather than leaving
      // the pre-run object in place.
      expect(state.projectDiffCache.__full__).not.toBe(staleFull);
      expect(state.projectDiffCache["src/b.rs"]).not.toBe(staleScoped);
    });

    resolveInvoke();
    await sendPromise;
  });

  it("leaves the viewed session's diff alone when another session's run ends", async () => {
    const viewed = { files: [] };
    state.selectedSessionId = "s1";
    state.projectDiffCache = { __full__: viewed };
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Test");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    // The stream belongs to a session the operator is not looking at.
    state.streaming.sessionId = "s2";

    emitActivity({ type: "run_completed", status: "completed", content: "ok", reasoning: null, error: null });

    // A background run must not blank the panel's diff.
    expect(state.projectDiffCache.__full__).toBe(viewed);

    resolveInvoke();
    await sendPromise;
  });
});

describe("stream_waiting liveness frames", () => {
  it("latch the waiting fact, and any real activity retires it", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hello");
    await vi.waitFor(() => expect(state.streaming).not.toBeNull());

    // Reasoning flows, then the model goes silent for 45 s mid-thought —
    // the loop's stream_waiting announcement carries the silence.
    emitActivity({ type: "reasoning_delta", delta: "hmm", accumulated: "hmm", accumulated_truncated: false, delta_only: false });
    expect(state.streaming.status).toBe("reasoning");
    emitActivity({ type: "stream_waiting", silent_ms: 45000 });
    expect(state.streaming.streamWaiting).toMatchObject({ silentMs: 45000 });

    // The moment the model speaks again the waiting fact is gone — it lives
    // exactly while the silence does.
    emitActivity({ type: "reasoning_delta", delta: " more", accumulated: "hmm more", accumulated_truncated: false, delta_only: false });
    expect(state.streaming.streamWaiting).toBeNull();

    resolveInvoke();
    await sendPromise;
  });

  it("absent on a fresh stream — an old gateway that never sends the frame changes nothing", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hello");
    await vi.waitFor(() => expect(state.streaming).not.toBeNull());
    emitActivity({ type: "status", phase: "thinking", message: "Calling glm-5.3-flash" });
    expect(state.streaming.streamWaiting).toBeNull();
    resolveInvoke();
    await sendPromise;
  });

  it("dates the turn: dispatch and newest frame, so a wait can name its own age", async () => {
    // The honest phase label (render/run-activity.js's liveTurnPhase) is
    // built on these two stamps alone — without them a standing label cannot
    // tell a 300 ms provider from a 40 s one, nor either from a dead stream.
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hello");
    await vi.waitFor(() => expect(state.streaming).not.toBeNull());

    // A fresh send has produced nothing: both stamps are its dispatch.
    expect(state.streaming.sentAt).toBeTypeOf("number");
    expect(state.streaming.lastEventAt).toBeGreaterThanOrEqual(state.streaming.sentAt);
    expect(Date.now() - state.streaming.sentAt).toBeLessThan(5_000);

    // Every frame of any kind moves the silence clock — here a status line,
    // which is not output at all and still proves the run is being served.
    const dispatchedAt = state.streaming.sentAt;
    state.streaming.lastEventAt = 0;
    emitActivity({ type: "status", phase: "thinking", message: "Calling glm-5.3-flash" });
    expect(state.streaming.lastEventAt).toBeGreaterThan(0);
    // The dispatch stamp is a fixed fact about the turn and never moves.
    expect(state.streaming.sentAt).toBe(dispatchedAt);

    resolveInvoke();
    await sendPromise;
  });
});

// The live row renders FROM THE FROZEN BOUNDARY (render/chat.js
// liveRowBodyHtml): formatted in the same paint the words arrive, and
// byte-identical whether the row is dirty or freshly parsed — the stability
// contract, because a suffix rendered as plain text carried a trailing line
// that vanished when the parsed form replaced it, and the one-line flip per
// parse cycle read as a jerk while the view followed the tail.
describe("formatted stream tail — sync tail render", () => {
  async function streamWithBlocks(text) {
    const { streamSend } = await import("../state/streaming.js");
    const send = streamSend("Hello");
    await vi.waitFor(() => expect(state.streaming).not.toBeNull());
    emitActivity({ type: "content_delta", delta: text, accumulated: text, accumulated_truncated: false, delta_only: false });
    // The inline fallback parses synchronously; the throttle needs one
    // window (real timers — the send's own awaits hang under fake ones).
    await new Promise((resolve) => setTimeout(resolve, 120));
    return { send, row: lastTextRow(state.streaming) };
  }

  it("renders an appended prose tail formatted, not as a plain span", async () => {
    const covered = "One.\n\nTwo.\n\nThree.\n\nFour.";
    const { send, row } = await streamWithBlocks(covered);
    expect(row.streamState).not.toBeNull();

    emitActivity({ type: "content_delta", delta: " Plus **bold** words.", accumulated: covered + " Plus **bold** words.", accumulated_truncated: false, delta_only: true });

    state.centerTab = "chat";
    const { renderChat } = await import("../render.js");
    renderChat();
    const html = document.querySelector(".message-list").innerHTML;
    expect(html).toContain("<strong>bold</strong>");
    expect(html).not.toContain("stream-tail");

    emitActivity({ type: "run_completed", status: "completed", content: "done", reasoning: null, error: null });
    resolveInvoke();
    await send;
  });

  it("grows an unclosed fence as ONE block — the tail continues it", async () => {
    const covered = "Alpha.\n\nBeta.\n\nIntro.\n\n```js\nconst x = 1;\n";
    const { send, row } = await streamWithBlocks(covered);
    expect(row.streamState).not.toBeNull();

    emitActivity({ type: "content_delta", delta: "const y = 2;", accumulated: covered + "const y = 2;", accumulated_truncated: false, delta_only: true });

    state.centerTab = "chat";
    const { renderChat } = await import("../render.js");
    renderChat();
    const html = document.querySelector(".message-list").innerHTML;
    // Both fence lines live in ONE code block — the tail did not close the
    // fence at the accepted parse's edge and open a second one. Fence code is
    // highlighted and URL-encoded into the copy button's data attribute, so
    // assert on the encoded form.
    expect((html.match(/class="code-block"/g) || []).length).toBe(1);
    expect(html).toContain("const%20y%20%3D%202");
    expect(html).not.toContain("stream-tail");

    emitActivity({ type: "run_completed", status: "completed", content: "done", reasoning: null, error: null });
    resolveInvoke();
    await send;
  });

  it("renders the SAME html before and after the parse lands — no reflow at promotion", async () => {
    const covered = "One.\n\nTwo.\n\nThree.\n\nFour.";
    const { send, row } = await streamWithBlocks(covered);
    expect(row.streamState).not.toBeNull();

    const tail = " Plus **bold** words.\n\nAnd a last line.";
    emitActivity({ type: "content_delta", delta: tail, accumulated: covered + tail, accumulated_truncated: false, delta_only: true });

    state.centerTab = "chat";
    const { renderChat } = await import("../render.js");
    renderChat();
    const dirty = document.querySelector(".message-list").innerHTML;
    expect(dirty).toContain("<strong>bold</strong>");

    // The parse lands on the SAME text (nothing new streamed meanwhile): the
    // bubble must render identically — a difference here IS the layout flip
    // the operator reads as a jerk.
    await new Promise((resolve) => setTimeout(resolve, 120));
    renderChat();
    expect(document.querySelector(".message-list").innerHTML).toBe(dirty);

    emitActivity({ type: "run_completed", status: "completed", content: "done", reasoning: null, error: null });
    resolveInvoke();
    await send;
  });

  it("degrades to the escaped span only when the sync slice outgrows its cap", async () => {
    const covered = "One.\n\nTwo.\n\nThree.\n\nFour.";
    const { send, row } = await streamWithBlocks(covered);

    // A stalled parse cycle let the tail grow past STREAM_TAIL_SYNC_PARSE_MAX.
    row.text = covered + "x".repeat(9000);

    state.centerTab = "chat";
    const { renderChat } = await import("../render.js");
    renderChat();
    expect(document.querySelector(".message-list").innerHTML).toContain("stream-tail");

    emitActivity({ type: "run_completed", status: "completed", content: "done", reasoning: null, error: null });
    resolveInvoke();
    await send;
  });
});

// A provider that resumes its prose after thinking again (GLM 5.3 on an
// aggregator emits a reasoning delta mid-sentence) must not chop the answer:
// the operator reads one paragraph, and the resumed delta must not cost a
// structural paint per token.
describe("prose across an interleaved reasoning phase", () => {
  // The rows are driven straight into a fresh stream: these cases are about
  // the reducer's fold, and streamSend's latch/invoke dance only adds a hang.
  async function openStream() {
    const { freshStreamingState, applyStreamActivityPayload } = await import("../state/streaming.js");
    const stream = freshStreamingState("s1");
    state.streaming = stream;
    let seq = 0;
    const emitActivity = (activity) =>
      applyStreamActivityPayload(stream, { sequence: ++seq, session_id: "s1", run_id: "r1", activity });
    return { stream, emitActivity };
  }

  it("keeps one prose row when a reasoning phase interrupts a word", async () => {
    const { stream, emitActivity } = await openStream();

    emitActivity({ type: "content_delta", delta: "Everything's mapped — editing all files now, sav", accumulated: "", delta_only: true });
    emitActivity({ type: "reasoning_delta", delta: ".", accumulated: "", delta_only: true });
    emitActivity({ type: "content_delta", delta: "ing", accumulated: "", delta_only: true });

    // The reasoning row moves above the open paragraph, so the prose row is
    // the tail again and the sentence is whole.
    expect(stream.events.map((row) => row.kind)).toEqual(["reasoning", "text"]);
    expect(lastTextRow(stream).text).toBe("Everything's mapped — editing all files now, saving");

    state.centerTab = "chat";
    const { renderChat, renderTranscript } = await import("../render/chat.js");
    renderChat();
    // The section paint skips transcript children; one transcript paint is
    // what patches the bubble and clears the structural flag.
    renderTranscript();
    const rows = [...document.querySelectorAll(".message-list [data-rrow]")].map(
      (row) => row.textContent.replace(/\s+/g, " ").trim(),
    );
    expect(rows.at(-1)).toContain("now, saving");

    // One structural paint for the move, then the tail fast path again: the
    // next delta must not re-flag the row list.
    expect(stream.rowsStructureDirty).toBe(false);
    emitActivity({ type: "content_delta", delta: "!", accumulated: "", delta_only: true });
    expect(stream.rowsStructureDirty).toBe(false);
    expect(stream.events.length).toBe(2);
    expect(lastTextRow(stream).text).toBe("Everything's mapped — editing all files now, saving!");
  });

  it("leaves the rows untouched when reasoning only precedes the answer", async () => {
    const { stream, emitActivity } = await openStream();

    emitActivity({ type: "reasoning_delta", delta: "Let me think.", accumulated: "", delta_only: true });
    emitActivity({ type: "content_delta", delta: "The answer.", accumulated: "", delta_only: true });

    expect(stream.events.map((row) => row.kind)).toEqual(["reasoning", "text"]);
    expect(lastTextRow(stream).text).toBe("The answer.");
  });

  it("joins a stopped run's text segments into one paragraph", async () => {
    const { stream, emitActivity } = await openStream();

    emitActivity({ type: "content_delta", delta: "First half.", accumulated: "", delta_only: true });
    emitActivity({
      type: "tool_started",
      tool_call_id: "t1",
      tool_name: "read",
      summary: "read x.rs",
      arguments_json: "{}",
    });
    emitActivity({ type: "tool_completed", tool_call_id: "t1", tool_name: "read", success: true, duration_ms: 4, output_preview: "ok" });
    emitActivity({ type: "content_delta", delta: " Second half.", accumulated: "", delta_only: true });

    // A stop is terminal without a content-bearing seal: the streamed words
    // are the run's only words, so they must not stay split (or vanish).
    emitActivity({
      type: "run_completed",
      status: "cancelled",
      content: "This run was cancelled before it finished.",
      reasoning: null,
      error: null,
    });

    const texts = stream.events.filter((row) => row.kind === "text");
    expect(texts.length).toBe(1);
    expect(texts[0].text).toBe("First half. Second half.");
    // The harness's cancel note is model context for the NEXT run, never the
    // bubble's words.
    expect(stream.content).toBe("First half. Second half.");
  });

  it("keeps streamed prose when a completed terminal carries no content", async () => {
    const { stream, emitActivity } = await openStream();

    emitActivity({ type: "content_delta", delta: "All done here.", accumulated: "", delta_only: true });
    emitActivity({ type: "run_completed", status: "completed", content: "", reasoning: null, error: null });

    // The terminal frame carries no content: the streamed words are the run's
    // only words, so they must survive the seal.
    const texts = stream.events.filter((row) => row.kind === "text");
    expect(texts.length).toBe(1);
    expect(texts[0].text).toBe("All done here.");
  });
});
