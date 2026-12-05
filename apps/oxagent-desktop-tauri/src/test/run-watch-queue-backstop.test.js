// The stranded-draft backstop (send-queue fix).
//
// A queued draft is delivered by the run terminal it was waiting on: this
// thread's stream terminal, the gateway-run terminal in `pollGatewayRun`, or
// the swarm handoff. A terminal this client never runs — a socket dropped
// mid-run, a window hidden through the final frame, a stream torn down without
// its finalize — leaves nothing to fire the queue, so the words sit in the
// composer reading "runs next turn" while nothing is coming. The idle tick is
// the one recurring surface that survives that gap, and the tests below pin
// both halves of its contract: it DOES fire on positive gateway proof that the
// thread is idle, and it never fires on anything less — an unadopted live run,
// an unreachable gateway, a payload the client could not read. A false
// positive here would spend a turn the operator never asked for, so the
// negative cases carry the weight.

import { describe, it, expect, beforeEach } from "vitest";
import { state, invokeMock } from "./_harness.js";

const DRAFT = "wipe the toml once the migration is truly done";

function idleSnapshot() {
  return { status: 200, body: JSON.stringify({ active_run: null, runs: [] }) };
}

function liveSnapshot() {
  return {
    status: 200,
    body: JSON.stringify({
      active_run: { run_id: "r1", session_id: "s1", status: "running" },
      runs: [],
    }),
  };
}

let sends;

function mockGateway(oxloopResponse) {
  invokeMock.mockImplementation(async (cmd, args) => {
    if (cmd === "stream_agent_activity") {
      sends.push(args);
      return "";
    }
    if (cmd === "gateway_request" && args?.path?.endsWith("/oxloop?detail=false")) {
      if (typeof oxloopResponse === "function") return oxloopResponse();
      return oxloopResponse;
    }
    return { status: 200, body: "{}" };
  });
}

beforeEach(async () => {
  invokeMock.mockReset();
  const streaming = await import("../state/streaming.js");
  const runWatch = await import("../state/run-watch.js");
  streaming.resetAttachLatchesForTest();
  runWatch.resetRunWatchForTest();
  sends = [];
  state.selectedSessionId = "s1";
  state.streaming = null;
  state.streams = {};
  state.oxloop = null;
  state.sessions = [{ session_id: "s1", title: "Test", message_count: 0 }];
  state.history = [];
  state.historyOffset = 0;
  state.drafts = {};
  state.attachments = [];
  state.toasts = [];
  state.messageQueue = {
    s1: [{ id: "q1", message: DRAFT, attachments: [], kind: "queued" }],
  };
});

describe("an idle tick delivers a draft whose terminal never arrived", () => {
  it("sends the queued words once the gateway reports the thread idle", async () => {
    mockGateway(idleSnapshot());
    const { runWatchTick } = await import("../state/run-watch.js");

    await runWatchTick();

    expect(sends).toHaveLength(1);
    expect(JSON.stringify(sends[0])).toContain(DRAFT);
    // The queue entry is consumed exactly as the terminal drains consume it.
    // (The composer's own words are not asserted here: this harness's stream
    // never emits a frame, so the pre-acceptance restore path puts the text
    // back — an artifact of the mock, not of the drain.)
    expect(state.messageQueue.s1 ?? []).toHaveLength(0);
  });

  it("a later tick cannot send the same words twice", async () => {
    mockGateway(idleSnapshot());
    const { runWatchTick } = await import("../state/run-watch.js");

    await runWatchTick();
    await runWatchTick();

    expect(sends).toHaveLength(1);
  });
});

describe("the backstop never fires on anything less than proof", () => {
  it("keeps the draft while a run the client has not adopted is live", async () => {
    mockGateway(liveSnapshot());
    const { runWatchTick } = await import("../state/run-watch.js");

    await runWatchTick();

    expect(sends).toHaveLength(0);
    expect(state.messageQueue.s1).toHaveLength(1);
    // The tick adopted the run instead — the queue waits for its real terminal.
    expect(state.oxloop?.run_id).toBe("r1");
  });

  it("keeps the draft when the probe cannot reach the gateway", async () => {
    mockGateway(() => {
      throw new Error("connection refused");
    });
    const { runWatchTick } = await import("../state/run-watch.js");

    await runWatchTick();

    expect(sends).toHaveLength(0);
    expect(state.messageQueue.s1).toHaveLength(1);
  });

  it.each([
    // A body we parsed but could not read is SILENCE, not an idle session: the
    // gateway never said `active_run: null` here.
    ["a truncated snapshot", { status: 200, body: JSON.stringify({ runs: [] }) }],
    ["an error status", { status: 503, body: JSON.stringify({ active_run: null }) }],
  ])("keeps the draft on %s", async (_label, response) => {
    mockGateway(response);
    const { runWatchTick } = await import("../state/run-watch.js");

    await runWatchTick();

    expect(sends).toHaveLength(0);
    expect(state.messageQueue.s1).toHaveLength(1);
  });

  it("keeps the draft when the operator is viewing another thread", async () => {
    mockGateway(idleSnapshot());
    state.sessions.push({ session_id: "s2", title: "Other", message_count: 0 });
    state.selectedSessionId = "s2";
    const { runWatchTick } = await import("../state/run-watch.js");

    await runWatchTick();

    // The queue is per thread and drains when its own thread is on screen —
    // an off-screen queue must never send into a thread nobody is reading.
    expect(sends).toHaveLength(0);
    expect(state.messageQueue.s1).toHaveLength(1);
  });
});
