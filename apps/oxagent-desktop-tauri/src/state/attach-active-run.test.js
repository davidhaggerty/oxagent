// Tests for the run re-attach: a gateway-active run (page reloaded mid-run,
// or switched to a thread with a running task) is adopted into the streaming
// reducer through the re-attach SSE with no new POST. A transport failure
// tears the attached view down quietly (the run-watch poll keeps the busy
// state honest) and latches per run id so the background refresh cannot
// retry-loop.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock } from "../test/_harness.js";
import { attachActiveRun, resetAttachLatchesForTest } from "./streaming.js";

/// The frame channel's invoke. An attach also reads the in-flight turn's text
/// (`GET /oxloop/live`, `api.js::fetchLiveTurn`), so "the last call" is no
/// longer the stream's — select by command instead.
function lastInvokeArgs() {
  const call = invokeMock.mock.calls.filter(([cmd]) => cmd === "stream_oxloop_events").at(-1);
  return call ? { name: call[0], args: call[1] } : null;
}

/// How many times the frame channel was opened — the count that says whether a
/// latched run id re-subscribed.
function streamCalls() {
  return invokeMock.mock.calls.filter(([cmd]) => cmd === "stream_oxloop_events").length;
}

beforeEach(() => {
  resetAttachLatchesForTest();
  invokeMock.mockReset();
  invokeMock.mockResolvedValue(undefined);
  state.streaming = null;
  state.oxloop = { run_id: "run-1", status: "running" };
  state.selectedSessionId = "s1";
  state.baseUrl = "http://127.0.0.1:18789";
  state.token = "t";
  state.error = null;
  state.lastRun = null;
  state.history = [];
});

describe("attachActiveRun", () => {
  it("adopts the active run into a fresh streaming state and subscribes", () => {
    attachActiveRun("s1");
    expect(state.streaming).not.toBeNull();
    expect(state.streaming.sessionId).toBe("s1");
    expect(state.streaming.attached).toBe(true);
    const { name, args } = lastInvokeArgs();
    expect(name).toBe("stream_oxloop_events");
    // BG-1: the attach rides the gateway's cursor-gated replay — without a
    // cursor the stream is live-only and a run joined mid-flight is blind to
    // everything emitted before the subscribe.
    expect(args.path).toBe("/api/v1/sessions/s1/oxloop/events?since_seq=0");
    expect(args.token).toBe("t");
  });

  it("folds replayed oxloop frames into the nudge ledger", () => {
    attachActiveRun("s1");
    const { args } = lastInvokeArgs();
    // The replay half's wire shape: the raw event nested under `event`,
    // carried by `replayed: true` frames (gateway session_api.rs replay_frame).
    args.onEvent.onmessage({
      type: "activity",
      payload: {
        runtime: "oxloop",
        session_id: "s1",
        run_id: "run-1",
        seq: 12,
        replayed: true,
        event: {
          name: "oxloop.iteration.started",
          iteration: 3,
          message: "iteration 3",
          payload: null,
        },
      },
    });
    expect(state.streaming.nudges["oxloop.iteration.started"].count).toBe(1);
    expect(state.streaming.turn).toBe(3);
  });

  it("folds a resync.required frame as a ledger entry, not an error", () => {
    attachActiveRun("s1");
    const { args } = lastInvokeArgs();
    args.onEvent.onmessage({
      type: "activity",
      payload: {
        session_id: "s1",
        event: {
          name: "oxloop.resync.required",
          iteration: null,
          message: "replay window exceeded",
          payload: { since_seq: 0 },
        },
      },
    });
    // The attached view survives (the live tail continues after a resync).
    expect(state.streaming).not.toBeNull();
    expect(state.streaming.nudges["oxloop.resync.required"].count).toBe(1);
  });

  it("folds live activity frames through the shared reducer", () => {
    attachActiveRun("s1");
    const { args } = lastInvokeArgs();
    args.onEvent.onmessage({
      type: "activity",
      payload: {
        sequence: 1,
        session_id: "s1",
        activity: { type: "content_delta", delta: "hello", accumulated_truncated: true },
      },
    });
    // The folded rows own the delta text (F-DP-29) — the shared reducer's
    // whole-run mirror stays empty until the terminal frame.
    expect(state.streaming.events.filter((r) => r.kind === "text").pop().text).toBe("hello");
  });

  it("skips when a stream already owns the session or no run is active", () => {
    attachActiveRun("s1");
    const callsAfterFirst = invokeMock.mock.calls.length;
    // A second call while attached must not re-subscribe…
    attachActiveRun("s1");
    expect(invokeMock.mock.calls.length).toBe(callsAfterFirst);
    // …and a session without an active run must not attach at all.
    state.streaming = null;
    state.oxloop = null;
    attachActiveRun("s1");
    expect(state.streaming).toBeNull();
    expect(invokeMock.mock.calls.length).toBe(callsAfterFirst);
  });

  it("a transport error tears the view down quietly and latches the run id", () => {
    attachActiveRun("s1");
    const { args } = lastInvokeArgs();
    args.onEvent.onmessage({
      type: "error",
      message: "Gateway returned 404: no route",
      category: "network",
    });
    // The attached view is gone, no fake run-error card, and the busy state
    // stays governed by state.oxloop (the run-watch poll's business).
    expect(state.streaming).toBeNull();
    expect(state.lastRun).toBeNull();
    // The failed run id is latched: a re-attach attempt for the same run
    // must not re-subscribe.
    attachActiveRun("s1");
    expect(streamCalls()).toBe(1);
    // A NEW run id on the same session retries.
    state.oxloop = { run_id: "run-2", status: "running" };
    attachActiveRun("s1");
    expect(streamCalls()).toBe(2);
  });

  it("an invoke rejection latches too, so a route-less gateway is not hammered", async () => {
    invokeMock.mockRejectedValue(new Error("unknown command"));
    attachActiveRun("s1");
    await Promise.resolve();
    await Promise.resolve();
    expect(state.streaming).toBeNull();
    attachActiveRun("s1");
    expect(streamCalls()).toBe(1);
  });
});
