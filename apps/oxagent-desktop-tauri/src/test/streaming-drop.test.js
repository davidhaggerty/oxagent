// The dropped-stream recovery guard in state/streaming.js. When the Tauri
// stream command RESOLVES without a terminal activity event (an SSE stream that
// died silently), the guard finalizes the turn so the composer doesn't stay
// busy forever and queued follow-ups can drain.
//
// Defined in its OWN test file on purpose: streaming.test.js's "drains queued
// messages" case leaves a drain stream pending indefinitely, which wedges the
// module-level `submitting` latch in streaming.js. Vitest isolates each test
// file's module registry, so this file gets a fresh streaming.js whose latch is
// clean — a streamSend here always reaches the invoke.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock } from "./_harness.js";

let channel = null;
let resolveInvoke = null;

beforeEach(() => {
  invokeMock.mockReset();
  invokeMock.mockImplementation((cmd, opts) => {
    if (cmd === "stream_agent_activity") {
      channel = opts?.onEvent;
      return new Promise((r) => { resolveInvoke = r; });
    }
    return Promise.resolve("{}");
  });
  state.streaming = null;
  state.streams = {};
  state.sendingSessions = [];
  state.lastUserMessageBySession = {};
  state.selectedSessionId = "s1";
  state.error = null;
  state.sessions = [{ session_id: "s1", title: "Test", message_count: 0 }];
  state.history = [];
  state.drafts = {};
  state.attachments = [];
  state.messageQueue = {};
  state.editingMessageIndex = null;
  state.composerMode = {};
  state.fleet = { selected_agent_id: null };
  channel = null;
  resolveInvoke = null;
});

// Point the run-snapshot read at one live run, leaving every other gateway
// route on this file's default stub. The drop guard's probe and the run
// watch's poll are the same request, so both sides see it.
function stubActiveRun(activeRun) {
  invokeMock.mockImplementation((cmd, opts) => {
    if (cmd === "stream_agent_activity") {
      channel = opts?.onEvent;
      return new Promise((r) => { resolveInvoke = r; });
    }
    if (cmd === "gateway_request" && String(opts?.path || "").includes("/oxloop?detail=false")) {
      return Promise.resolve({ active_run: activeRun });
    }
    return Promise.resolve("{}");
  });
}

describe("dropped-stream recovery", () => {
  it("finalizes a stream that resolves without a terminal event so the composer recovers", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hello");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    expect(state.streaming.status).toBe("thinking");
    // No terminal event is emitted — the stream command just returns (the SSE
    // connection died silently). The guard must close the live slice.
    resolveInvoke();
    await sendPromise;
    expect(state.sendingSessions).toEqual([]);
    await vi.waitFor(() => expect(state.streaming).toBeNull());
    expect(state.error).toBeNull();
  });

  it("a genuine drop files the durable dropped card", async () => {
    const { streamSend, streamError } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hello");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    resolveInvoke();
    await sendPromise;
    // The durable card is the post-finalize surface: once the history reload
    // cleared the live slice, the remembered client error is all that's left.
    await vi.waitFor(() => expect(state.streaming).toBeNull());
    // RELIABILITY-015 unchanged: the guard's own behavior on a real drop.
    expect(streamError()?.category).toBe("dropped");
    expect(streamError()?.durable).toBe(true);
  });

  it("a stream that ends while the gateway still owns the run adopts it — no card", async () => {
    const { streamSend, streamError } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hello");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    // The socket ended; the run did not (a gateway restart's keep-alive, a
    // response the server closed while the loop kept working). Only the
    // run snapshot can tell the two apart.
    stubActiveRun({ run_id: "r-live", status: "running" });
    resolveInvoke();
    await sendPromise;
    // No durable failure to dismiss: the turn is still running, so the honest
    // surface is the run's own live view.
    expect(streamError()).toBeNull();
    expect(state.sendingSessions).toEqual([]);
    // The re-attach took the session — the operator lost a socket, not a view.
    expect(state.streaming?.attached).toBe(true);
    await vi.waitFor(() => {
      const attached = invokeMock.mock.calls.find(
        ([cmd, args]) => cmd === "stream_oxloop_events" && String(args?.path).includes("since_seq=0"),
      );
      expect(attached).toBeTruthy();
    });
  });

  it("a probe that cannot answer falls through to the card (fail-open)", async () => {
    const { streamSend, streamError } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hello");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    // A gateway that cannot answer the probe is not evidence of a live run:
    // the guard keeps RELIABILITY-015's failure surface rather than silently
    // treating an unknown as "still working".
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "stream_agent_activity") {
        channel = opts?.onEvent;
        return new Promise((r) => { resolveInvoke = r; });
      }
      if (cmd === "gateway_request") return Promise.reject(new Error("gateway down"));
      return Promise.resolve("{}");
    });
    resolveInvoke();
    await sendPromise;
    await vi.waitFor(() => expect(state.streaming).toBeNull());
    expect(streamError()?.category).toBe("dropped");
    expect(streamError()?.durable).toBe(true);
  });

  it("an operator stop that lost the IPC race finalizes quietly — never a dropped card", async () => {
    const { streamSend, streamStop, streamError } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hello");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    // Stop mid-flight: the cancel POST resolves via the mock, the terminal
    // stream frames never arrive, then invoke resolves with the stream still
    // in-flight. The stop latch must turn the guard into a quiet "stopped"
    // finalize — an intentional stop is not a transport failure.
    await streamStop();
    resolveInvoke();
    await sendPromise;
    expect(streamError()).toBeNull();
    await vi.waitFor(() => expect(state.streaming).toBeNull());
  });

  it("a stop on a hung cancel call still exempts the stream (latch set before the POST)", async () => {
    const { streamSend, streamError } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hello");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    // A cancel POST that never resolves must not matter: the latch is set
    // before the POST. Simulate by marking the live stream directly — the
    // same field streamStop sets.
    state.streaming.stopRequested = true;
    resolveInvoke();
    await sendPromise;
    expect(streamError()).toBeNull();
  });

  it("a newer attached stream owns the surface — the dead send's guard is a no-op", async () => {
    const { streamSend, streamError } = await import("../state/streaming.js");
    const sendPromise = streamSend("first turn");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    // Between the terminal handoff and the invoke resolution, finalizeStream's
    // adoption installed a NEW streaming object (a goal-drain continuation):
    // a fresh "thinking" stream for the same session.
    const continuation = {
      sessionId: "s1",
      status: "thinking",
      content: "",
      lastMessage: "continuation",
    };
    const deadStream = state.streaming;
    state.streaming = continuation;
    resolveInvoke();
    await sendPromise;
    // The guard must NOT read the continuation's "thinking" as the dead
    // stream's status: no dropped card, and the newer stream survives intact.
    expect(streamError()).toBeNull();
    expect(state.streaming).toBe(continuation);
    expect(state.streaming.status).toBe("thinking");
    expect(deadStream.stopRequested ?? false).toBe(false);
  });

  it("a dead send declares itself dropped without touching another thread's live stream", async () => {
    const { streamSend } = await import("../state/streaming.js");
    // The send rides the selected session s1…
    const sendPromise = streamSend("Hello");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    // …while another thread's live stream runs in parallel. Routing is
    // per-session: s2's stream must be untouched by s1's dropped-declare.
    const other = { sessionId: "s2", status: "thinking", content: "", lastMessage: "other" };
    state.streams.s2 = other;
    state.sessions.push({ session_id: "s2", title: "Other", message_count: 0 });
    resolveInvoke();
    await sendPromise;
    // s1's stream (EOF with no terminal frame) is honestly declared dropped…
    expect(state.streams.s1.status).toBe("error");
    expect(state.streams.s1.error?.category).toBe("dropped");
    // …and s2's parallel stream is untouched.
    expect(state.streams.s2).toBe(other);
    expect(state.streams.s2.status).toBe("thinking");
  });

  it("a terminal frame that lands behind the invoke resolution finalizes — never a dropped card", async () => {
    const { streamSend, streamError } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hello");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    // The shell's stream command returns the instant it forwards the terminal
    // `summary` frame; the run's `run_completed` activity is its own Tauri
    // channel message and can land one task behind that invoke resolution.
    // The run finished — the guard must let the terminal fold settle the turn
    // instead of filing the dropped card over a completed answer.
    resolveInvoke();
    setTimeout(() => {
      channel.onmessage({
        type: "activity",
        payload: {
          session_id: "s1",
          run_id: "r1",
          activity: {
            type: "run_completed",
            status: "completed",
            content: "ok",
            reasoning: null,
            error: null,
          },
        },
      });
    }, 0);
    await sendPromise;
    await vi.waitFor(() => expect(state.streaming).toBeNull());
    expect(streamError()).toBeNull();
  });
});
