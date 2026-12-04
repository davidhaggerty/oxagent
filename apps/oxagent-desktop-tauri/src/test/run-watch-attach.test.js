// Regression tests for the run-watch attach seams: a runtime-launched run
// (a goal-drain continuation) must always end up with a client live-stream
// Attach. The the /goal ack's finalize loadSession saw the fresh
// goal run but its re-attach call bounced off the still-set streaming state;
// pollGatewayRun then refreshed the banner forever without ever attaching,
// and the idle adopt path never fired while state.oxloop was set — the live
// view stayed dark until a page reload.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock } from "./_harness.js";

const ACTIVE_RUN = { run_id: "goal-run-1", session_id: "s1", status: "running" };

function gatewaySnapshot(path) {
  // The open path fetches /oxloop?detail=false — match the bare endpoint
  // regardless of query string.
  if (path.split("?")[0].endsWith("/oxloop")) {
    return { status: 200, body: JSON.stringify({ active_run: ACTIVE_RUN, runs: [ACTIVE_RUN] }) };
  }
  return { status: 200, body: "{}" };
}

beforeEach(async () => {
  invokeMock.mockReset();
  // Module-level attach latches (attachInFlight/attachFailedRun) and the
  // run-watch clock would otherwise leak between tests: a forever-pending
  // stream promise in one test keeps the in-flight latch set for the next.
  const streaming = await import("../state/streaming.js");
  const runWatch = await import("../state/run-watch.js");
  streaming.resetAttachLatchesForTest();
  runWatch.resetRunWatchForTest();
  state.selectedSessionId = "s1";
  state.streaming = null;
  state.oxloop = null;
  state.sendingSessionId = null;
  state.history = [];
  state.sessions = [{ session_id: "s1", title: "Test", message_count: 0 }];
  state.lastRun = null;
  state.goal = null;
  state.drafts = {};
  state.attachments = [];
  state.messageQueue = {};
});

describe("run-watch attach recovery", () => {
  it("pollGatewayRun attaches the live stream when an active run has no stream", async () => {
    // The poison state: state.oxloop is set (the run is known) with NO live
    // stream — the idle adopt path only runs while state.oxloop is null, so
    // the poll is the only recurring surface left to attach.
    state.oxloop = { ...ACTIVE_RUN };
    invokeMock.mockImplementation(async (cmd, opts = {}) => {
      if (cmd === "stream_oxloop_events") {
        return new Promise(() => {}); // the re-attach stream stays open
      }
      if (cmd === "gateway_request") return gatewaySnapshot(opts.path || "");
      return "{}";
    });
    const { runWatchTick } = await import("../state/run-watch.js");
    await runWatchTick();
    expect(invokeMock.mock.calls.some(([cmd]) => cmd === "stream_oxloop_events")).toBe(true);
    expect(state.streaming?.attached).toBe(true);
    expect(state.streaming?.sessionId).toBe("s1");
  });

  it("does not attach while a stream already owns the session", async () => {
    const { freshStreamingState } = await import("../state/streaming.js");
    // A finalizing stream (status "done") is not isStreaming(), so the poll
    // runs — but it must not steal the view from the stream owner.
    state.streaming = { ...freshStreamingState("s1"), status: "done" };
    state.oxloop = { ...ACTIVE_RUN };
    invokeMock.mockImplementation(async (cmd, opts = {}) => {
      if (cmd === "gateway_request") return gatewaySnapshot(opts.path || "");
      return "{}";
    });
    const { runWatchTick } = await import("../state/run-watch.js");
    await runWatchTick();
    expect(invokeMock.mock.calls.some(([cmd]) => cmd === "stream_oxloop_events")).toBe(false);
  });

  it("the send's finalize adopts a run that registered mid-finalize", async () => {
    // The goal-replace race: finalize's loadSession runs while state.streaming
    // is still set, so its attach call bounces; the clear at the end of
    // finalize must adopt what the snapshot found.
    let channel = null;
    let resolveInvoke = null;
    invokeMock.mockImplementation(async (cmd, opts = {}) => {
      if (cmd === "stream_agent_activity") {
        channel = opts?.onEvent;
        return new Promise((r) => { resolveInvoke = r; });
      }
      if (cmd === "stream_oxloop_events") {
        return new Promise(() => {});
      }
      if (cmd === "gateway_request") return gatewaySnapshot(opts.path || "");
      return "{}";
    });
    const { streamSend } = await import("../state/streaming.js");
    const send = streamSend("/goal new objective");
    await vi.waitFor(() => expect(channel).not.toBeNull());
    channel.onmessage({
      type: "activity",
      payload: {
        sequence: 1,
        session_id: "s1",
        run_id: "r1",
        activity: { type: "run_completed", status: "completed", content: "Goal set", reasoning: null, error: null },
      },
    });
    resolveInvoke();
    await send;
    // Let the finalize IIFE's loadSession chain (many best-effort hydrations)
    // drain before asserting on the adopted live view.
    await new Promise((r) => setTimeout(r, 50));
    await vi.waitFor(() => expect(state.streaming?.attached).toBe(true));
    expect(state.oxloop?.run_id).toBe("goal-run-1");
  });
});
