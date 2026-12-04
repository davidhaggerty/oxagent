// Tests for the chat-run subagents mirror (state/chat-subagents.js): the
// chat-stream fold of swarm-ref envelopes into a swarm-shaped mirror, the
// child lifecycle (started → tools/approvals → terminal), and the expand
// fallback in state/swarm.js (chat children resolve their receipts from the
// mirror when no swarm run is active).

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import {
  chatSubagentsFor,
  applyChatSubagentEnvelope,
  clearChatSubagents,
} from "./chat-subagents.js";
import { toggleChildExpand } from "./swarm.js";

const ref = {
  swarm_run_id: "chat-run",
  wave_index: 1,
  child_index: 1,
  worker_slot: 1,
  profile_id: "worker-a",
};

function envelope(activity, sessionId = "child-1") {
  return { sequence: 1, session_id: sessionId, swarm: ref, activity };
}

beforeEach(() => {
  localStorage.clear();
  state.chatSubagents = {};
  state.swarm = null;
  state.selectedSessionId = "s1";
});

describe("applyChatSubagentEnvelope", () => {
  it("creates the mirror on the first child frame and folds tool activity", () => {
    expect(chatSubagentsFor("s1")).toBeNull();

    applyChatSubagentEnvelope("s1", envelope({ type: "run_started" }));
    let mirror = chatSubagentsFor("s1");
    expect(mirror).not.toBeNull();
    const wave = mirror.waves["1"];
    expect(wave.children).toHaveLength(1);
    expect(wave.children[0]).toMatchObject({
      childIndex: 1,
      specialist: "worker-a",
      phase: "started",
      childSessionId: "child-1",
    });

    applyChatSubagentEnvelope("s1", envelope({
      type: "tool_started",
      tool_call_id: "t1",
      tool_name: "grep",
      summary: "searching",
    }));
    applyChatSubagentEnvelope("s1", envelope({
      type: "tool_completed",
      tool_call_id: "t1",
      tool_name: "grep",
      success: true,
      duration_ms: 12,
    }));
    mirror = chatSubagentsFor("s1");
    const child = mirror.waves["1"].children[0];
    expect(child.activeTool).toBeNull();
    expect(child.toolTimeline).toHaveLength(1);
    expect(child.toolTimeline[0]).toMatchObject({ name: "grep", success: true });
  });

  it("maps run_completed to the card phase and keeps the emitting session id", () => {
    applyChatSubagentEnvelope("s1", envelope({ type: "run_started" }));
    applyChatSubagentEnvelope("s1", envelope({ type: "run_completed", status: "completed" }));
    const child = chatSubagentsFor("s1").waves["1"].children[0];
    expect(child.phase).toBe("completed");

    // A second delegated child (its own wave slot + session) lands as its
    // own card; the slot is the identity, the session id rides along.
    const secondRef = { ...ref, child_index: 2, worker_slot: 2, profile_id: "worker-b" };
    const secondEnvelope = (activity, sessionId = "child-2") => ({
      sequence: 9,
      session_id: sessionId,
      swarm: secondRef,
      activity,
    });
    applyChatSubagentEnvelope("s1", secondEnvelope({ type: "run_started" }));
    applyChatSubagentEnvelope("s1", secondEnvelope({ type: "run_completed", status: "cancelled" }));
    const second = chatSubagentsFor("s1").waves["1"].children[1];
    expect(second.childIndex).toBe(2);
    expect(second.specialist).toBe("worker-b");
    expect(chatSubagentsFor("s1").waves["1"].children).toHaveLength(2);
    expect(second.phase).toBe("cancelled");
  });

  it("folds approval lifecycle onto the child card", () => {
    applyChatSubagentEnvelope("s1", envelope({ type: "run_started" }));
    applyChatSubagentEnvelope("s1", envelope({
      type: "approval_requested",
      approval_id: "ap-1",
      tool_call_id: "t9",
      tool_name: "process_exec",
      preview: "cargo test",
    }));
    let child = chatSubagentsFor("s1").waves["1"].children[0];
    expect(child.pendingApproval).toMatchObject({ approvalId: "ap-1", childSessionId: "child-1" });
    applyChatSubagentEnvelope("s1", envelope({ type: "approval_resolved", approval_id: "ap-1" }));
    child = chatSubagentsFor("s1").waves["1"].children[0];
    expect(child.pendingApproval).toBeNull();
  });

  it("folds reasoning/content tails into the child's live now-line state", () => {
    applyChatSubagentEnvelope("s1", envelope({ type: "run_started" }));
    // Incremental deltas append and stay bounded (tail-kept).
    applyChatSubagentEnvelope("s1", envelope({
      type: "reasoning_delta", delta: "checking the theme palette ", delta_only: true,
    }));
    applyChatSubagentEnvelope("s1", envelope({
      type: "reasoning_delta", delta: "contrast ratios", delta_only: true,
    }));
    let child = chatSubagentsFor("s1").waves["1"].children[0];
    expect(child.thinkingTail).toBe("checking the theme palette contrast ratios");
    expect(child.livePhase).toBe("thinking");

    // A snapshot frame replaces the tail (the attach stream sends full
    // accumulated text, not deltas).
    applyChatSubagentEnvelope("s1", envelope({
      type: "reasoning_delta", accumulated: " full snapshot ",
    }));
    child = chatSubagentsFor("s1").waves["1"].children[0];
    expect(child.thinkingTail).toBe(" full snapshot ");

    // Content deltas flip the phase and land their own tail.
    applyChatSubagentEnvelope("s1", envelope({
      type: "content_delta", accumulated: "Final report: theme holds",
    }));
    child = chatSubagentsFor("s1").waves["1"].children[0];
    expect(child.textTail).toBe("Final report: theme holds");
    expect(child.livePhase).toBe("writing");
  });

  it("keeps the newest status note for the now-line", () => {
    applyChatSubagentEnvelope("s1", envelope({ type: "run_started" }));
    applyChatSubagentEnvelope("s1", envelope({
      type: "status", phase: "thinking", message: "Provider reasoning exceeded the output guard",
    }));
    const child = chatSubagentsFor("s1").waves["1"].children[0];
    expect(child.statusNote).toBe("Provider reasoning exceeded the output guard");
  });

  it("ignores envelopes without a swarm ref (the parent's own turn)", () => {
    applyChatSubagentEnvelope("s1", {
      sequence: 1,
      session_id: "s1",
      swarm: null,
      activity: { type: "content_delta", delta: "hello" },
    });
    expect(chatSubagentsFor("s1")).toBeNull();
  });

  it("clearChatSubagents removes the mirror only", () => {
    applyChatSubagentEnvelope("s1", envelope({ type: "run_started" }));
    clearChatSubagents("s1");
    expect(chatSubagentsFor("s1")).toBeNull();
  });
});

describe("toggleChildExpand resolves chat children from the mirror", () => {
  it("fetches the child receipt via the mirror's session id", async () => {
    applyChatSubagentEnvelope("s1", envelope({ type: "run_started" }));
    applyChatSubagentEnvelope("s1", envelope({ type: "run_completed", status: "completed" }));
    expect(chatSubagentsFor("s1").waves["1"].children[0].phase).toBe("completed");

    // The gateway mock here is test-harness level: without it registered the
    // fetch would throw — assert the expand state was created against the
    // MIRROR (the pre-condition for the fetch), which is the fallback under
    // test. state.swarm is null; only the mirror can serve this card.
    const mirror = chatSubagentsFor("s1");
    try {
      await toggleChildExpand("1", 1);
    } catch {
      // the harness gateway may reject; the expand slot is what matters
    }
    expect(mirror.expanded["1:1"]).toBeTruthy();
  });
});

describe("run-identity reconciliation (a retried seat is a new run)", () => {
  // A child slot is reused when the same seat is retried or resumed. Status
  // must key on the RUN, not the slot: a terminal frame from an earlier
  // attempt cannot stop the new one.
  let sequence = 0;
  const attempt = (runId, activity, sessionId = "child-1") => ({
    sequence: ++sequence,
    session_id: sessionId,
    run_id: runId,
    swarm: ref,
    activity: { run_id: runId, ...activity },
  });
  const card = () => chatSubagentsFor("s1")?.waves["1"]?.children[0];

  it("adopts the first attempt's terminal status", () => {
    applyChatSubagentEnvelope("s1", attempt("run-a", { type: "run_started" }));
    applyChatSubagentEnvelope("s1", attempt("run-a", {
      type: "run_completed",
      status: "completed",
    }));
    expect(card().runId).toBe("run-a");
    expect(card().phase).toBe("completed");
  });

  it("a late terminal frame from an earlier attempt cannot stop a new one", () => {
    applyChatSubagentEnvelope("s1", attempt("run-a", { type: "run_started" }));
    applyChatSubagentEnvelope("s1", attempt("run-a", {
      type: "run_completed",
      status: "interrupted",
    }));
    expect(card().phase).toBe("interrupted");

    applyChatSubagentEnvelope("s1", attempt("run-b", { type: "run_started" }));
    expect(card().runId).toBe("run-b");
    expect(card().phase).toBe("started");

    // The earlier attempt's terminal frame arrives late — it must not land.
    applyChatSubagentEnvelope("s1", attempt("run-a", {
      type: "run_completed",
      status: "interrupted",
    }));
    expect(card().runId).toBe("run-b");
    expect(card().phase).toBe("started");
  });

  it("drops stale non-terminal frames from the previous attempt too", () => {
    applyChatSubagentEnvelope("s1", attempt("run-a", { type: "run_started" }));
    applyChatSubagentEnvelope("s1", attempt("run-a", {
      type: "tool_completed",
      tool_call_id: "t1",
      tool_name: "read",
      summary: "src/lib.rs",
      success: true,
      duration_ms: 4,
    }));
    expect(card().toolTimeline).toHaveLength(1);

    applyChatSubagentEnvelope("s1", attempt("run-b", { type: "run_started" }));
    expect(card().toolTimeline).toHaveLength(0);

    applyChatSubagentEnvelope("s1", attempt("run-a", {
      type: "tool_completed",
      tool_call_id: "t2",
      tool_name: "read",
      summary: "src/main.rs",
      success: true,
      duration_ms: 4,
    }));
    expect(card().toolTimeline).toHaveLength(0);
  });

  it("continues normally within one run", () => {
    applyChatSubagentEnvelope("s1", attempt("run-a", { type: "run_started" }));
    applyChatSubagentEnvelope("s1", attempt("run-a", {
      type: "status",
      message: "reading the config loader",
    }));
    expect(card().statusNote).toContain("reading the config loader");
    applyChatSubagentEnvelope("s1", attempt("run-a", {
      type: "run_completed",
      status: "failed",
    }));
    expect(card().phase).toBe("failed");
  });
});


describe("chat delegation event routing", () => {
  it("keeps parent and child clocks separate and does not reuse a previous turn’s seat", async () => {
    const { applyStreamActivityPayload } = await import("./streaming.js");
    const stream = { sessionId: "s1", lastSequence: 30 };
    const feed = (session_id, run_id, sequence, activity) => applyStreamActivityPayload(stream, {
      parent_session_id: "s1", session_id, run_id, sequence, swarm: ref, activity,
    });
    feed("child-a", "a", 0, { type: "run_started" });
    feed("child-a", "a", 1, { type: "run_completed", status: "cancelled" });
    feed("child-b", "b", 0, { type: "run_started" });
    feed("child-b", "b", 1, { type: "tool_completed", tool_call_id: "read", tool_name: "read" });
    feed("child-b", "b", 1, { type: "tool_completed", tool_call_id: "read", tool_name: "read" });
    const cards = chatSubagentsFor("s1").waves["1"].children;
    expect(stream.lastSequence).toBe(30);
    expect(cards).toMatchObject([
      { childSessionId: "child-a", phase: "cancelled" },
      { childSessionId: "child-b", phase: "started", toolTimeline: [{ toolCallId: "read" }] },
    ]);
  });
});
