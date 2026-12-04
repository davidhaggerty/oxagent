// The queue drain's bounded retry (send-queue fix): a queued message whose
// send bounces BEFORE the gateway accepts it (provider unreachable, transport
// blip) must be re-sent automatically — the operator should never have to
// manually resend a queued message over a transient failure. Lives in its own
// file for a fresh module registry: a drain's stream wedges the module-level
// submit latch (see streaming.test.js's NOTE).

import { describe, it, expect, beforeEach } from "vitest";
import { state, invokeMock } from "./_harness.js";

function transportFailure() {
  // What the shell bridge reports when the stream never connects: an error
  // frame with no sequence and no content — the pre-acceptance signature.
  return JSON.stringify({ type: "error", message: "connection refused", category: "network" });
}

describe("drainQueuedMessage — a bounced queued send retries itself", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    state.selectedSessionId = "s1";
    state.toasts = [];
    state.drafts = {};
    state.attachments = [];
    state.messageQueue = {};
    state.streams = {};
    state.sendingSessions = [];
    state.lastUserMessageBySession = {};
    state.sessions = [{ session_id: "s1", title: "T" }];
    state.history = [];
    state.historyOffset = 0;
    state.oxloop = null;
  });

  it("re-sends on a short backoff when the first attempt never connects", async () => {
    state.messageQueue = {
      s1: [{ id: "q1", message: "still do the thing", attachments: [], kind: "queued" }],
    };
    let streamCalls = 0;
    invokeMock.mockImplementation((cmd) => {
      if (cmd !== "stream_agent_activity") return Promise.resolve("{}");
      streamCalls += 1;
      // First attempt: transport failure before any frame. The retry resolves
      // quietly (a dropped-stream rebuild is fine — this test counts dials,
      // not the terminal handoff).
      if (streamCalls === 1) return Promise.reject(new Error(transportFailure()));
      return Promise.resolve("{}");
    });

    const { drainQueuedMessage } = await import("../state/streaming.js");
    await drainQueuedMessage("s1");

    expect(streamCalls).toBeGreaterThanOrEqual(2);
    // The queue is drained either way — the entry was consumed for the first
    // attempt, and the retry carries the same words.
    expect(state.messageQueue.s1 ?? []).toHaveLength(0);
  });

  it("gives up after the bounded attempts and leaves the failure surface standing", async () => {
    state.messageQueue = {
      s1: [{ id: "q1", message: "still do the thing", attachments: [], kind: "queued" }],
    };
    let streamCalls = 0;
    invokeMock.mockImplementation((cmd) => {
      if (cmd !== "stream_agent_activity") return Promise.resolve("{}");
      streamCalls += 1;
      return Promise.reject(new Error(transportFailure()));
    });

    const { drainQueuedMessage } = await import("../state/streaming.js");
    await drainQueuedMessage("s1");

    // 3 attempts, then the existing failure surface (error card + the words
    // restored to the composer) stands — no unbounded loop against a dead
    // endpoint.
    expect(streamCalls).toBe(3);
    expect(state.streams.s1?.status).toBe("error");
    expect(state.drafts.s1).toBe("still do the thing");
  });
});
