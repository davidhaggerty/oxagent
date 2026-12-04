// Parallel streams: threads run side by side. A submit on thread B while
// thread A streams is a REAL send on B (no cross-thread queue, no global
// stop-banner); events route per session; one run's finalize leaves the
// other's stream intact. The same-thread queue (submit during THAT thread's
// own stream) is unchanged.
//
// Defined in its OWN test file on purpose (same reason as
// streaming-drop.test.js): the streamed sends here leave streaming.js's
// per-session send latches busy, and Vitest's per-file module registry gives
// every case a clean slate.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock } from "./_harness.js";

// Every stream_agent_activity invoke, in order: { channel, resolve, path }.
let streams = null;

beforeEach(() => {
  streams = [];
  invokeMock.mockReset();
  invokeMock.mockImplementation((cmd, opts) => {
    if (cmd === "stream_agent_activity") {
      let resolve;
      const promise = new Promise((r) => { resolve = r; });
      streams.push({ channel: opts?.onEvent, resolve, path: opts?.path });
      return promise;
    }
    // The finalize path runs refreshAll → loadCore, and applySessionsList
    // re-resolves the selected session against this list — it must contain
    // the viewed thread or the session load loses its target.
    if (opts?.path === "/api/v1/sessions") {
      return Promise.resolve(JSON.stringify({ sessions: state.sessions }));
    }
    return Promise.resolve("{}");
  });
  state.streams = {};
  state.sendingSessions = [];
  state.lastUserMessageBySession = {};
  state.selectedSessionId = "s2";
  state.error = null;
  state.sessions = [
    { session_id: "s1", title: "Busy", message_count: 0 },
    { session_id: "s2", title: "Fresh", message_count: 0 },
    { session_id: "s3", title: "Third", message_count: 0 },
  ];
  state.history = [];
  state.drafts = {};
  state.attachments = [];
  state.messageQueue = {};
  state.editingMessageIndex = null;
  state.composerMode = {};
  state.fleet = { selected_agent_id: null };
});

function streamCalls() {
  return invokeMock.mock.calls.filter(([cmd]) => cmd === "stream_agent_activity");
}

function emitActivity(entry, activity, sequence = 1) {
  entry.channel.onmessage({ type: "activity", payload: { activity, sequence } });
}

async function completeStream(entry, content) {
  emitActivity(entry, { type: "run_completed", status: "completed", content, error: null }, 2);
  entry.resolve();
  await entry.promise;
}

describe("parallel streams", () => {
  it("a submit on thread B while thread A streams sends immediately — no queue, no stop-banner", async () => {
    const { submits } = await import("../actions/sessions.js");
    // Thread A streams in the background; the operator is viewing B.
    state.streams = { s1: { sessionId: "s1", status: "streaming", content: "" } };
    state.drafts.s2 = "run this here";
    state.attachments = ["docs/note.md"];

    submits["send-message"]({ data: { message: "run this here" } });

    expect(state.error).toBeNull();
    expect(state.messageQueue.s2 ?? []).toHaveLength(0);
    // The message rode out as a real send on B's stream endpoint.
    await vi.waitFor(() => expect(streams).toHaveLength(1));
    expect(streams[0].path).toContain("/sessions/s2/stream");
    expect(JSON.parse(invokeMock.mock.calls.find(([cmd]) => cmd === "stream_agent_activity")[1].body).message).toBe("run this here");
    expect(state.drafts.s2).toBe("");
    expect(state.attachments).toEqual([]);
    await completeStream(streams[0], "s2 done");
  });

  it("a same-thread submit during its own stream interrupts and queues (never a second stream)", async () => {
    const { submits } = await import("../actions/sessions.js");
    state.selectedSessionId = "s1";
    state.streams = { s1: { sessionId: "s1", status: "streaming", content: "" } };
    state.messageQueue = {};

    submits["send-message"]({ data: { message: "follow-up" } });

    expect(state.error).toBeNull();
    // Interrupted, not doubled: the cancel goes out and the words wait in the
    // queue for the terminal drain — no second stream launches underneath.
    expect(invokeMock.mock.calls.some(([cmd, args]) =>
      cmd === "gateway_request"
      && String(args?.path || "") === "/api/v1/sessions/s1/oxloop/cancel")).toBe(true);
    expect(state.messageQueue.s1).toHaveLength(1);
    expect(state.messageQueue.s1[0].message).toBe("follow-up");
    expect(streams).toHaveLength(0);
  });

  it("two threads stream in parallel: events route per session and one finalizing leaves the other live", async () => {
    const { streamSend } = await import("../state/streaming.js");
    state.selectedSessionId = "s2";
    const sendA = streamSend("A's turn", [], { sessionId: "s1" });
    await vi.waitFor(() => expect(streams).toHaveLength(1));
    const sendB = streamSend("B's turn", [], { sessionId: "s2" });
    await vi.waitFor(() => expect(streams).toHaveLength(2));
    const [entryA, entryB] = streams;

    // Each channel's frames fold into THAT session's entry only. Frames are
    // full snapshots (no delta_only mark) — the non-incremental fold. The
    // folded rows own the text (F-DP-29).
    emitActivity(entryA, { type: "content_delta", accumulated: "alpha" });
    emitActivity(entryB, { type: "content_delta", accumulated: "beta" }, 1);
    expect(state.streams.s1.events.filter((r) => r.kind === "text").pop().text).toBe("alpha");
    expect(state.streams.s2.events.filter((r) => r.kind === "text").pop().text).toBe("beta");
    expect(state.streams.s1.status).toBe("streaming");
    expect(state.streams.s2.status).toBe("streaming");

    // A's run completes while B is viewed: A's entry clears, B stays live.
    await completeStream(entryA, "alpha done");
    await sendA;
    await vi.waitFor(() => expect(state.streams.s1).toBeUndefined());
    expect(state.streams.s2?.status).toBe("streaming");
    expect(state.streams.s2.events.filter((r) => r.kind === "text").pop().text).toBe("beta");

    await completeStream(entryB, "beta done");
    await sendB;
    await vi.waitFor(() => expect(state.streams.s2).toBeUndefined());
  });

  it("the same-thread queue drains at this thread's terminal — another thread's live stream does not block it", async () => {
    const { streamSend, queueMessage } = await import("../state/streaming.js");
    state.selectedSessionId = "s2";
    // A real stream runs on s1 (background) while the operator queues on s2 —
    // s2 itself must be streaming for the queue to take the message.
    const sendA = streamSend("A's turn", [], { sessionId: "s1" });
    await vi.waitFor(() => expect(streams).toHaveLength(1));
    const sendB = streamSend("B's turn", [], { sessionId: "s2" });
    await vi.waitFor(() => expect(streams).toHaveLength(2));
    const entryB = streams[1];
    expect(queueMessage("queued follow-up", [], "queued", "s2")).toBeTruthy();
    expect(state.messageQueue.s2).toHaveLength(1);

    // B's terminal drains B's own queue while A still streams.
    await completeStream(entryB, "B done");
    await sendB;
    await vi.waitFor(() => expect(streams).toHaveLength(3));
    expect(streamCalls()[2][1].path).toContain("/sessions/s2/stream");
    expect(JSON.parse(streamCalls()[2][1].body).message).toBe("queued follow-up");
    expect(state.messageQueue.s2).toHaveLength(0);

    await completeStream(streams[2], "B follow-up done");
    await completeStream(streams[0], "A done");
    await sendA;
    await vi.waitFor(() => expect(state.streams.s1).toBeUndefined());
  });
});

describe("grug off vs stale swarm launch metadata", () => {
  it("an explicit Off sends a normal chat turn on a session whose surface still says on", async () => {
    // The reproduction: the thread was launched as a swarm once, so the
    // session still carries the launch's delegation metadata. The operator's
    // explicit Off is the newer decision and must win for an ordinary Send —
    // no swarm POST, no launch, just the streaming chat path.
    const { submits } = await import("../actions/sessions.js");
    const { getAgentsMode } = await import("../state.js");
    state.agentsMode = { s2: "off" };
    // A stale launch-era server surface, hydrated into the mirror.
    state.grugRosters = { s2: { surface: "on", roster: null } };
    state.swarmLaunchArmed = {};
    expect(getAgentsMode("s2")).toBe("off");

    submits["send-message"]({ data: { message: "just a normal question" } });

    await vi.waitFor(() => expect(streams).toHaveLength(1));
    expect(streams[0].path).toContain("/sessions/s2/stream");
    expect(
      invokeMock.mock.calls.some(([, opts]) => opts?.path === "/api/v1/sessions/s2/swarm"),
    ).toBe(false);
    await completeStream(streams[0], "answered");
  });

  it("an armed launch is the only state that routes Send into a swarm", async () => {
    const { submits } = await import("../actions/sessions.js");
    const stateModule = await import("../state.js");
    state.agentsMode = { s2: "on" };
    state.swarmLaunchArmed = { s2: true };

    submits["send-message"]({ data: { message: "plan and split this" } });

    await vi.waitFor(() => expect(
      invokeMock.mock.calls.some(([, opts]) => opts?.path === "/api/v1/sessions/s2/swarm"),
    ).toBe(true));
    // The arm is one Send long: it clears with the launch, so the next message
    // is an ordinary turn.
    expect(stateModule.getSwarmLaunchArmed("s2")).toBe(false);
    expect(streams).toHaveLength(0);
  });
});
