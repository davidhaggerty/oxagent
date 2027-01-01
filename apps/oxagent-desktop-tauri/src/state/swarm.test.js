// Tests for the Grug Swarm client (state/swarm.js) plus the Agents-mode
// delegation control it shares with the composer (state/core.js). Covers the
// per-session mode, the wave-progress reducer (swarm.progress → waves;
// swarm.completed → terminal), and launchSwarm's initial-state setup. Uses the
// same fake-invoke + channel-emitter harness as streaming.test.js.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state, invokeMock } from "../test/_harness.js";

// The swarm_subscribe Channel captured from the invoke mock, so tests can emit
// synthetic SwarmEvents via channel.onmessage. A deferred promise lets tests
// control when the subscription "completes".
let channel = null;
let resolveSubscribe = null;
let resolveSwarmPost = null;

beforeEach(() => {
  localStorage.clear();
  invokeMock.mockReset();
  invokeMock.mockImplementation((cmd, opts) => {
    if (cmd === "swarm_subscribe") {
      channel = opts?.onEvent;
      return new Promise((r) => { resolveSubscribe = r; });
    }
    // gateway_request returns { status, body }. The swarm POST path calls
    // gatewayWithStatus() and asserts status === 202; resolve with the 202 body.
    if (cmd === "gateway_request" && typeof opts?.path === "string" && opts.path.endsWith("/swarm")) {
      return new Promise((r) => { resolveSwarmPost = r; });
    }
    // All other gateway_request calls (sessions, history, oxloop/cancel…):
    // return empty-but-valid JSON so the loaders don't throw.
    return Promise.resolve({ status: 200, body: "{}" });
  });
  state.swarms.clear();
  state.swarmEnabled = {};
  state.agentsMode = {};
  state.pickerAuto = {};
  // getAgentsMode() resolves an un-configured session through the hydrated
  // delegation surface, so a stale roster from an earlier test would flip the
  // default. Rebuild every mirror the mode reads.
  state.grugRosters = {};
  state.selectedSessionId = "s1";
  state.error = null;
  state.sessions = [{ session_id: "s1", title: "Test", message_count: 0 }];
  state.history = [];
  state.drafts = {};
  state.attachments = [];
  state.fleet = { selected_agent_id: null };
  channel = null;
  resolveSubscribe = null;
  resolveSwarmPost = null;
});

// Emit a synthetic SwarmEvent into the captured Channel's onmessage handler.
function emit(event) {
  channel?.onmessage?.(event);
}

// A progress event payload matching the gateway's SwarmProgressEvent shape.
function progress(overrides = {}) {
  return {
    session_id: "s1",
    wave_index: 1,
    phase: "started",
    child_index: 1,
    wave_size: 1,
    specialist: "researcher",
    task_preview: "investigate the auth flow",
    ...overrides,
  };
}

describe("grug toggle (the delegation control)", () => {
  it("defaults off and stores an explicit per-session choice", async () => {
    const { getAgentsMode, setAgentsMode } = await import("./core.js");
    expect(getAgentsMode("s1")).toBe("off");

    setAgentsMode("on", "s1");
    expect(getAgentsMode("s1")).toBe("on");
    expect(JSON.parse(localStorage.getItem("oxagent.agentsMode"))).toEqual({ s1: "on" });

    setAgentsMode("off", "s1");
    expect(getAgentsMode("s1")).toBe("off");
    expect(JSON.parse(localStorage.getItem("oxagent.agentsMode"))).toEqual({ s1: "off" });
  });

  it("normalizes the removed three-state pill's values", async () => {
    const { getAgentsMode, setAgentsMode } = await import("./core.js");
    // The old Solo is Off; Subagents and Swarm both meant "the family is
    // armed", which is exactly what On means now.
    setAgentsMode("solo", "s1");
    expect(getAgentsMode("s1")).toBe("off");
    setAgentsMode("subagents", "s1");
    expect(getAgentsMode("s1")).toBe("on");
    setAgentsMode("swarm", "s1");
    expect(getAgentsMode("s1")).toBe("on");
  });

  it("ignores an unknown mode without touching the stored choice", async () => {
    const { getAgentsMode, setAgentsMode } = await import("./core.js");
    setAgentsMode("on", "s1");
    setAgentsMode("warp", "s1");
    expect(getAgentsMode("s1")).toBe("on");
    expect(JSON.parse(localStorage.getItem("oxagent.agentsMode"))).toEqual({ s1: "on" });
    setAgentsMode("yolo", "s2");
    expect(getAgentsMode("s2")).toBe("off");
    expect(JSON.parse(localStorage.getItem("oxagent.agentsMode"))).toEqual({ s1: "on" });
  });

  it("derives on from the server delegation surface when no mode is stored", async () => {
    const { getAgentsMode, setAgentsMode } = await import("./core.js");
    state.grugRosters = { s1: { surface: "on" } };
    expect(getAgentsMode("s1")).toBe("on");
    // A stored mode is what the pill reads — it outranks the surface (the
    // set-agents-mode handler PATCHes the two back into agreement).
    setAgentsMode("off", "s1");
    expect(getAgentsMode("s1")).toBe("off");
    setAgentsMode("on", "s1");
    expect(getAgentsMode("s1")).toBe("on");
    // The launch-stamped default surface is not an operator On.
    state.grugRosters = { s1: { surface: "auto" } };
    state.agentsMode = {};
    expect(getAgentsMode("s1")).toBe("off");
    // Nor is an explicit server Off.
    state.grugRosters = { s1: { surface: "off" } };
    expect(getAgentsMode("s1")).toBe("off");
  });

  it("is independent per session", async () => {
    const { getAgentsMode, setAgentsMode } = await import("./core.js");
    setAgentsMode("on", "s1");
    expect(getAgentsMode("s1")).toBe("on");
    expect(getAgentsMode("s2")).toBe("off");
  });

  it("defaults to the active session when no id is passed", async () => {
    const { getAgentsMode, setAgentsMode } = await import("./core.js");
    setAgentsMode("on");
    expect(getAgentsMode()).toBe("on");
    // No session at all is off, never a throw.
    state.selectedSessionId = null;
    expect(getAgentsMode()).toBe("off");
  });

  it("keeps the deliberate launch arm transient and per session", async () => {
    const { getSwarmLaunchArmed, setSwarmLaunchArmed } = await import("./core.js");
    expect(getSwarmLaunchArmed("s1")).toBe(false);
    setSwarmLaunchArmed(true, "s1");
    expect(getSwarmLaunchArmed("s1")).toBe(true);
    expect(getSwarmLaunchArmed("s2")).toBe(false);
    // Never persisted: a restored arm would turn the next ordinary Send into a
    // swarm launch.
    expect(localStorage.getItem("oxagent.swarmLaunchArmed")).toBeNull();
    setSwarmLaunchArmed(false, "s1");
    expect(getSwarmLaunchArmed("s1")).toBe(false);
  });

  it("exits a failed swarm cleanly through the Grug action", async () => {
    await import("../actions.js");
    state.agentsMode = { s1: "on" };
    state.swarmLaunchArmed = { s1: true };
    state.swarm = { sessionId: "s1", status: "failed", goal: "g", waves: {}, seq: 1 };
    state.error = "model unavailable";
    const button = document.createElement("button");
    button.dataset.action = "set-agents-mode";
    button.dataset.value = "off";
    document.body.append(button);

    button.click();
    // The handler PATCHes the surface before it settles, so the synchronous
    // teardown has to finish on a later frame.
    await new Promise((resolve) => setTimeout(resolve, 0));

    expect(state.agentsMode.s1).toBe("off");
    expect(state.swarmLaunchArmed.s1).toBeUndefined();
    expect(state.swarm).toBeNull();
    expect(state.error).toBeNull();
    button.remove();
  });

  it("toggles the floating activity window and bumps the liveness clock", async () => {
    // §6: the expanded activity lives in the float window; the toggle opens
    // and closes it instead of growing the inline banner.
    const { toggleSwarmActivity } = await import("./swarm.js");
    state.swarm = { sessionId: "s1", status: "running", waves: {}, seq: 0 };
    state.floatWindows.swarm.open = false;
    toggleSwarmActivity();
    expect(state.floatWindows.swarm.open).toBe(true);
    expect(state.swarm.seq).toBe(1);
    toggleSwarmActivity();
    expect(state.floatWindows.swarm.open).toBe(false);
    expect(state.swarm.seq).toBe(2);
  });
});

describe("swarm progress reducer", () => {
  it("folds started events into waves and promotes launching → running", async () => {
    const { handleSwarmEvent } = await import("./swarm.js");
    state.swarm = { sessionId: "s1", status: "launching", goal: "g", waves: {}, seq: 0 };

    handleSwarmEvent({ type: "progress", payload: progress({ wave_index: 1, child_index: 1, phase: "started", wave_size: 2 }) });
    expect(state.swarm.status).toBe("running");
    expect(state.swarm.waves["1"].children).toHaveLength(1);
    expect(state.swarm.waves["1"].children[0]).toMatchObject({ specialist: "researcher", phase: "started", childIndex: 1 });
    expect(state.swarm.waves["1"].size).toBe(2);

    handleSwarmEvent({ type: "progress", payload: progress({ wave_index: 1, child_index: 2, phase: "started", specialist: "implementer", task_preview: "write the fix" }) });
    expect(state.swarm.waves["1"].children).toHaveLength(2);
    expect(state.swarm.waves["1"].children[1].specialist).toBe("implementer");
    // Children stay ordered by child_index.
    expect(state.swarm.waves["1"].children.map((c) => c.childIndex)).toEqual([1, 2]);
  });

  it("upserts a child on phase transition (started → completed keeps one row)", async () => {
    const { handleSwarmEvent } = await import("./swarm.js");
    state.swarm = { sessionId: "s1", status: "running", goal: "g", waves: {}, seq: 0 };

    handleSwarmEvent({ type: "progress", payload: progress({ child_index: 1, phase: "started" }) });
    handleSwarmEvent({ type: "progress", payload: progress({ child_index: 1, phase: "completed" }) });
    expect(state.swarm.waves["1"].children).toHaveLength(1);
    expect(state.swarm.waves["1"].children[0].phase).toBe("completed");
  });

  it("folds the terminal event's artifact summary into the integration state (R30)", async () => {
    const { handleSwarmEvent } = await import("./swarm.js");
    state.swarm = { sessionId: "s1", status: "running", goal: "g", waves: {}, seq: 0 };
    handleSwarmEvent({ type: "progress", payload: progress({ child_index: 1, phase: "started" }) });

    // A captured artifact leaves the child reviewable.
    handleSwarmEvent({ type: "progress", payload: progress({
      child_index: 1, phase: "completed",
      artifact: { status: "captured", changed_file_count: 1, insertions: 2, deletions: 0, child_index: 1, commit_sha: "abc", ref_name: "refs/oxagent/swarm/r/1" },
    }) });
    expect(state.swarm.waves["1"].children[0].integrationState).toBe("pending_review");

    // A denied write / clean worktree: nothing captured — the honest state.
    handleSwarmEvent({ type: "progress", payload: progress({
      child_index: 2, phase: "started",
    }) });
    handleSwarmEvent({ type: "progress", payload: progress({
      child_index: 2, phase: "completed",
      artifact: { status: "no_changes", changed_file_count: 0, insertions: 0, deletions: 0, child_index: 2 },
    }) });
    expect(state.swarm.waves["1"].children.find((c) => c.childIndex === 2).integrationState).toBe("no_changes");
  });

  it("groups children by wave_index across multiple waves", async () => {
    const { handleSwarmEvent } = await import("./swarm.js");
    state.swarm = { sessionId: "s1", status: "running", goal: "g", waves: {}, seq: 0 };

    handleSwarmEvent({ type: "progress", payload: progress({ wave_index: 1, child_index: 1 }) });
    handleSwarmEvent({ type: "progress", payload: progress({ wave_index: 1, child_index: 2 }) });
    handleSwarmEvent({ type: "progress", payload: progress({ wave_index: 2, child_index: 1, wave_size: 1 }) });
    expect(Object.keys(state.swarm.waves)).toEqual(["1", "2"]);
    expect(state.swarm.waves["1"].children).toHaveLength(2);
    expect(state.swarm.waves["2"].children).toHaveLength(1);
  });

  it("bumps seq on every event so change-detection fires", async () => {
    const { handleSwarmEvent } = await import("./swarm.js");
    state.swarm = { sessionId: "s1", status: "running", goal: "g", waves: {}, seq: 0 };
    const before = state.swarm.seq;
    handleSwarmEvent({ type: "progress", payload: progress() });
    handleSwarmEvent({ type: "progress", payload: progress({ child_index: 2 }) });
    expect(state.swarm.seq).toBe(before + 2);
  });

  it("finalizes to completed on swarm.completed with totals", async () => {
    const { handleSwarmEvent } = await import("./swarm.js");
    state.swarm = { sessionId: "s1", status: "running", goal: "g", waves: {}, seq: 0, startedAt: Date.now() };
    handleSwarmEvent({ type: "completed", payload: { session_id: "s1", status: "completed", tokens_used: 4200, duration_ms: 32000 } });
    expect(state.swarm.status).toBe("completed");
    expect(state.swarm.tokensUsed).toBe(4200);
    expect(state.swarm.durationMs).toBe(32000);
    expect(state.swarm.completedAt).toBeGreaterThan(0);
  });

  it("finalizes with the durable wave trail fetched once post-run (#758 consumer)", async () => {
    // The live board's registration dies at drain — BEFORE run-finalize — so
    // the poll's last board refresh sees `[]`. The finalize path must fetch
    // the board once more (now the durable history) and keep it in s.board,
    // flagged historical, so the terminal banner keeps the Wave channel.
    const { handleSwarmEvent } = await import("./swarm.js");
    state.swarm = { sessionId: "s1", status: "running", goal: "g", waves: {}, board: [], seq: 0, startedAt: Date.now() };
    const boardCalls = [];
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "gateway_request" && opts?.path?.endsWith("/swarm/board")) {
        boardCalls.push(opts.path);
        return Promise.resolve({
          status: 200,
          body: JSON.stringify({
            historical: true,
            waves: [{ wave: 0, notes: [{ seq: 1, author: "worker 1 (small)", at: "2026-08-25T00:00:00Z", message: "claiming src/lib.rs" }] }],
          }),
        });
      }
      return Promise.resolve({ status: 200, body: "{}" });
    });
    handleSwarmEvent({ type: "completed", payload: { session_id: "s1", status: "completed" } });
    expect(state.swarm.status).toBe("completed");
    // The trail fetch is fire-and-forget — flush the microtask chain.
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(boardCalls.length).toBeGreaterThanOrEqual(1);
    expect(state.swarm.boardHistorical).toBe(true);
    expect(state.swarm.board).toHaveLength(1);
    expect(state.swarm.board[0].notes[0].message).toBe("claiming src/lib.rs");
  });

  it("finalizes to failed when swarm.completed carries status failed", async () => {
    const { handleSwarmEvent } = await import("./swarm.js");
    state.swarm = { sessionId: "s1", status: "running", goal: "g", waves: {}, seq: 0, startedAt: Date.now() };
    handleSwarmEvent({ type: "completed", payload: { session_id: "s1", status: "failed", error: "boom", duration_ms: 100 } });
    expect(state.swarm.status).toBe("failed");
    expect(state.swarm.error).toBe("boom");
  });

  // R26: the stop path and the snapshot-poll fallback both finalize
  // with status "cancelled" — collapsing it into "completed" rendered
  // "Swarm completed" for a run the operator had just stopped.
  it("finalizes to cancelled when the terminal event carries status cancelled (R26)", async () => {
    const { handleSwarmEvent } = await import("./swarm.js");
    state.swarm = { sessionId: "s1", status: "running", goal: "g", waves: {}, seq: 0, startedAt: Date.now() };
    handleSwarmEvent({ type: "completed", payload: { session_id: "s1", status: "cancelled", error: "Cancelled by operator", duration_ms: 2000 } });
    expect(state.swarm.status).toBe("cancelled");
    expect(state.swarm.durationMs).toBe(2000);
  });

  it("is a no-op once terminal (idempotent finalize)", async () => {
    const { handleSwarmEvent } = await import("./swarm.js");
    state.swarm = { sessionId: "s1", status: "completed", goal: "g", waves: {}, seq: 5, startedAt: 0, completedAt: 100, tokensUsed: 1 };
    handleSwarmEvent({ type: "completed", payload: { session_id: "s1", status: "completed", tokens_used: 999, duration_ms: 999 } });
    // Totals unchanged — the first finalize wins.
    expect(state.swarm.tokensUsed).toBe(1);
    expect(state.swarm.seq).toBe(5);
  });

  it("ignores events when state.swarm is null", async () => {
    const { handleSwarmEvent } = await import("./swarm.js");
    state.swarm = null;
    expect(() => handleSwarmEvent({ type: "progress", payload: progress() })).not.toThrow();
    expect(state.swarm).toBeNull();
  });
});

describe("swarm activity reducer (child approvals + tools)", () => {
  // Helper: build a swarm state with one started child in wave 1.
  function swarmWithChild() {
    return {
      sessionId: "s1",
      status: "running",
      goal: "g",
      waves: {
        "1": {
          waveIndex: 1,
          size: 1,
          children: [{
            childIndex: 1,
            specialist: "researcher",
            taskPreview: "investigate",
            phase: "started",
            childSessionId: "child-abc",
          }],
        },
      },
      seq: 0,
    };
  }

  // An activity event payload matching AgentActivityEvent wire shape.
  function activity(swarm, act) {
    return { swarm, activity: act };
  }

  it("does not repaint or persist unchanged tools on launched-worker text", async () => {
    const { handleSwarmEvent } = await import("./swarm.js");
    const { isRunSnapshotPollArmed } = await import("./poller.js");
    const { setRenderCallback } = await import("./render-scheduling.js");
    vi.useFakeTimers();
    const paints = vi.fn();
    setRenderCallback(paints);
    state.swarm = { ...swarmWithChild(), swarmRunId: "text-run" };
    const ref = { wave_index: 1, child_index: 1 };
    try {
      for (const type of ["reasoning_delta", "content_delta"]) {
        handleSwarmEvent({ type: "activity", payload: activity(ref, { type, delta: "hi" }) });
      }
      vi.advanceTimersByTime(600);
      expect(isRunSnapshotPollArmed("s1", "text-run")).toBe(true);
      expect(state.swarm.seq).toBe(0);
      expect(paints).not.toHaveBeenCalled();
      expect(invokeMock).not.toHaveBeenCalled();
    } finally {
      state.swarm = null;
      vi.advanceTimersByTime(3000);
      vi.useRealTimers();
      setRenderCallback(null);
    }
  });

  it("routes tool_started/tool_completed to the matching child card", async () => {
    const { handleSwarmEvent } = await import("./swarm.js");
    state.swarm = swarmWithChild();
    const swarmRef = { wave_index: 1, child_index: 1, worker_slot: 1, profile_id: "researcher" };

    handleSwarmEvent({ type: "activity", payload: activity(swarmRef, {
      type: "tool_started", tool_call_id: "tc1", tool_name: "read", summary: "Reading src/lib.rs",
    }) });
    expect(state.swarm.waves["1"].children[0].activeTool).toMatchObject({
      name: "read", summary: "Reading src/lib.rs",
    });

    handleSwarmEvent({ type: "activity", payload: activity(swarmRef, {
      type: "tool_completed", tool_call_id: "tc1", tool_name: "read",
      summary: "Reading src/lib.rs", success: true, duration_ms: 42,
    }) });
    const child = state.swarm.waves["1"].children[0];
    expect(child.activeTool).toBeNull();
    expect(child.toolTimeline).toHaveLength(1);
    expect(child.toolTimeline[0]).toMatchObject({ success: true, durationMs: 42 });
  });

  it("keeps the execution evidence on the child tool timeline", async () => {
    const { handleSwarmEvent } = await import("./swarm.js");
    state.swarm = swarmWithChild();
    const swarmRef = { wave_index: 1, child_index: 1, worker_slot: 1, profile_id: "researcher" };
    const args = JSON.stringify({ command: "cargo test", allow_network: false });

    handleSwarmEvent({ type: "activity", payload: activity(swarmRef, {
      type: "tool_started", tool_call_id: "tc1", tool_name: "process_exec",
      summary: "Running cargo test", arguments_json: args,
    }) });
    expect(state.swarm.waves["1"].children[0].activeTool.argumentsJson).toBe(args);

    handleSwarmEvent({ type: "activity", payload: activity(swarmRef, {
      type: "tool_completed", tool_call_id: "tc1", tool_name: "process_exec",
      summary: "Running cargo test", success: false, duration_ms: 900,
      error: "exit status 101", output_preview: "test result: FAILED. 3 passed; 1 failed",
    }) });
    const row = state.swarm.waves["1"].children[0].toolTimeline[0];
    expect(row).toMatchObject({
      success: false,
      error: "exit status 101",
      outputPreview: "test result: FAILED. 3 passed; 1 failed",
    });
    expect(row.argumentsJson).toBe(args);

    // A completion without a matching start (rejection events: undeclared
    // tool, plan-mode hold) lands its own row with whatever evidence rode
    // the completion event.
    handleSwarmEvent({ type: "activity", payload: activity(swarmRef, {
      type: "tool_completed", tool_call_id: "tc-reject", tool_name: "swarm_apply",
      summary: "swarm_apply", success: false, duration_ms: 0,
      error: "plan mode is active — file changes are blocked",
    }) });
    const rejected = state.swarm.waves["1"].children[0].toolTimeline[1];
    expect(rejected.toolCallId).toBe("tc-reject");
    expect(rejected.error).toContain("plan mode is active");
    expect(rejected.argumentsJson).toBeNull();
  });

  it("routes approval_requested to the child and clears it on approval_resolved", async () => {
    const { handleSwarmEvent } = await import("./swarm.js");
    state.swarm = swarmWithChild();
    const swarmRef = { wave_index: 1, child_index: 1, worker_slot: 1, profile_id: "researcher" };

    handleSwarmEvent({ type: "activity", payload: activity(swarmRef, {
      type: "approval_requested", approval_id: "appr1", tool_call_id: "tc2",
      tool_name: "process_exec", preview: "cargo test",
    }) });
    const child = state.swarm.waves["1"].children[0];
    expect(child.pendingApproval).toMatchObject({
      approvalId: "appr1", toolName: "process_exec", preview: "cargo test",
      childSessionId: "child-abc",
    });

    handleSwarmEvent({ type: "activity", payload: activity(swarmRef, {
      type: "approval_resolved", approval_id: "appr1", approved: true,
    }) });
    expect(state.swarm.waves["1"].children[0].pendingApproval).toBeNull();
  });
  it("carries the raw tool-call arguments on file-write child approvals", async () => {
    const { handleSwarmEvent } = await import("./swarm.js");
    state.swarm = swarmWithChild();
    const swarmRef = { wave_index: 1, child_index: 1, worker_slot: 1, profile_id: "researcher" };

    handleSwarmEvent({ type: "activity", payload: activity(swarmRef, {
      type: "approval_requested", approval_id: "appr2", tool_call_id: "tc3",
      tool_name: "workspace_patch", preview: "create hello.txt",
      arguments_json: JSON.stringify({ operations: [{ op: "create", path: "hello.txt", content: "hello world" }] }),
    }) });
    const child = state.swarm.waves["1"].children[0];
    expect(child.pendingApproval.argumentsJson).toContain("hello world");
    expect(child.pendingApproval.argumentsJson).toContain('"op":"create"');
  });

  it("routes no-swarm-ref events to the Big Brain planner fold", async () => {
    const { handleSwarmEvent } = await import("./swarm.js");
    state.swarm = swarmWithChild();
    state.streaming = null;
    const before = state.swarm.seq;

    // No swarm ref = the Big Brain's own planning turn: it seeds the shared
    // live bubble (the transcript renders it) instead of being dropped.
    handleSwarmEvent({ type: "activity", payload: { activity: { type: "status", phase: "thinking", message: "hmm" } } });
    expect(state.swarm.seq).toBe(before + 1);
    expect(state.streaming).not.toBeNull();
    expect(state.streaming.sessionId).toBe("s1");

    // Wrong wave — no crash, no child mutation.
    handleSwarmEvent({ type: "activity", payload: activity(
      { wave_index: 99, child_index: 1 }, { type: "tool_started", tool_call_id: "x", tool_name: "y", summary: "z" },
    ) });
    expect(state.swarm.waves["1"].children[0].activeTool).toBeUndefined();
  });
});

describe("swarm planner fold (Big Brain live bubble)", () => {
  // A parent activity envelope: the streaming planner sink serializes the
  // full AgentActivityEvent with `swarm: null` — no child ref. Sequences
  // increment because the shared reducer drops stale/duplicate sequences
  // (streaming-order plan Phase 5).
  let parentSeq = 1;
  function parentEnvelope(act) {
    return { sequence: parentSeq++, session_id: "s1", run_id: "run-1", swarm: null, activity: act };
  }

  beforeEach(() => {
    state.streaming = null;
  });

  it("seeds the shared live bubble and accumulates the reasoning trace", async () => {
    const { handleSwarmEvent } = await import("./swarm.js");
    state.swarm = { sessionId: "s1", status: "running", goal: "g", waves: {}, seq: 0, swarmRunId: "run-1" };

    handleSwarmEvent({ type: "activity", payload: parentEnvelope({
      type: "run_started", agent: "big-brain",
    }) });
    handleSwarmEvent({ type: "activity", payload: parentEnvelope({
      type: "reasoning_delta", delta: "split the goal", accumulated: "split the goal",
    }) });
    handleSwarmEvent({ type: "activity", payload: parentEnvelope({
      type: "reasoning_delta", delta: "into waves", accumulated: "split the goal into waves",
    }) });

    expect(state.streaming).not.toBeNull();
    expect(state.streaming.sessionId).toBe("s1");
    expect(state.streaming.status).toBe("reasoning");
    expect(state.streaming.reasoning).toBe("split the goal into waves");
  });

  it("reseeds the bubble on a second run_started (planner failover)", async () => {
    const { handleSwarmEvent } = await import("./swarm.js");
    state.swarm = { sessionId: "s1", status: "running", goal: "g", waves: {}, seq: 0, swarmRunId: "run-1" };

    handleSwarmEvent({ type: "activity", payload: parentEnvelope({ type: "run_started" }) });
    handleSwarmEvent({ type: "activity", payload: parentEnvelope({
      type: "content_delta", delta: "first planner died mid-sentence", accumulated: "first planner died mid-sentence",
    }) });
    // Failover: the gateway rewinds the transcript and re-emits run_started
    // under the same swarm run id. The bubble must reset, not append.
    handleSwarmEvent({ type: "activity", payload: parentEnvelope({ type: "run_started" }) });
    handleSwarmEvent({ type: "activity", payload: parentEnvelope({
      type: "content_delta", delta: "second attempt", accumulated: "second attempt",
    }) });

    // The bubble shows the SECOND attempt: the reseed wiped the first one's
    // rows, and the folded rows own the delta text (F-DP-29).
    expect(state.streaming.events.filter((r) => r.kind === "text").pop().text).toBe("second attempt");
  });

  it("never resurrects the bubble after the run finalized", async () => {
    const { handleSwarmEvent } = await import("./swarm.js");
    state.swarm = { sessionId: "s1", status: "running", goal: "g", waves: {}, seq: 0, swarmRunId: "run-1" };
    handleSwarmEvent({ type: "activity", payload: parentEnvelope({ type: "run_started" }) });
    expect(state.streaming).not.toBeNull();

    state.swarm.status = "completed";
    // releasePlannerBubble ran: the terminal handoff cleared the bubble.
    state.streaming = null;
    handleSwarmEvent({ type: "activity", payload: parentEnvelope({
      type: "content_delta", delta: "late straggler", accumulated: "late straggler",
    }) });
    // The run is terminal — a stale frame must not re-create the bubble.
    expect(state.streaming).toBeNull();
  });

  it("releases the bubble after finalize reloads history and drains the queue", async () => {
    vi.useFakeTimers();
    try {
      const { handleSwarmEvent } = await import("./swarm.js");
      const { queueMessage } = await import("./streaming.js");
      state.swarm = { sessionId: "s1", status: "running", goal: "g", waves: {}, seq: 0, swarmRunId: "run-1", startedAt: Date.now() };
      handleSwarmEvent({ type: "activity", payload: parentEnvelope({ type: "run_started" }) });
      expect(state.streaming).not.toBeNull();

      // A submit during the run queued behind the live bubble.
      queueMessage("follow-up after the swarm", [], "queued", "s1");
      expect(state.messageQueue?.["s1"]).toHaveLength(1);

      handleSwarmEvent({ type: "completed", payload: { status: "completed" } });
      // finalizeCompleted → refreshHistory (mocked gateway) → release: the
      // bubble clears only after the persisted history reload, then the
      // queued follow-up drains.
      await vi.advanceTimersByTimeAsync(50);
      expect(state.streaming).toBeNull();
      expect(state.messageQueue?.["s1"] ?? []).toHaveLength(0);
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("snapshot hydration — lost-SSE recovery (R27)", () => {
  // The per-run SSE is live-only (no replay): a child's `started` and
  // `approval_requested` can both fire before the subscription attaches.
  // The 3s snapshot poll must then rebuild the child card from scratch and
  // hydrate the server-derived pending approval so the operator can act.

  function emptyWavesState() {
    return {
      sessionId: "s1",
      status: "running",
      goal: "g",
      waves: {},
      seq: 0,
    };
  }

  it("creates a missing child card and hydrates its server-derived pending approval", async () => {
    const { hydrateChildrenFromSnapshot } = await import("./swarm.js");
    const s = emptyWavesState();
    hydrateChildrenFromSnapshot(s, [{
      child_index: 1,
      wave_index: 1,
      child_session_id: "child-uuid-1",
      specialist: "researcher",
      task: "investigate the flaky test",
      status: "started",
      tool_timeline: [{ name: "read", summary: "read src/lib.rs", success: true }],
      pending_approval: {
        approvalId: "appr9",
        approval_id: "appr9",
        toolCallId: "tc9",
        toolName: "workspace_patch",
        preview: "create note.txt",
        argumentsJson: JSON.stringify({ operations: [{ op: "create", path: "note.txt", content: "hi" }] }),
        childSessionId: "child-uuid-1",
        child_session_id: "child-uuid-1",
      },
    }]);
    const wave = s.waves["1"];
    expect(wave).toBeDefined();
    const child = wave.children.find((c) => c.childIndex === 1);
    expect(child).toMatchObject({
      specialist: "researcher",
      taskPreview: "investigate the flaky test",
      phase: "started",
      childSessionId: "child-uuid-1",
    });
    expect(child.toolTimeline).toHaveLength(1);
    // The card is actionable: approvalId + childSessionId drive the resolve
    // handler's POST to the child session's broker endpoint.
    expect(child.pendingApproval).toMatchObject({
      approvalId: "appr9",
      toolName: "workspace_patch",
      preview: "create note.txt",
      childSessionId: "child-uuid-1",
    });
    expect(child.pendingApproval.argumentsJson).toContain("note.txt");
  });

  it("fills absent fields on an existing child and never overwrites live state", async () => {
    const { hydrateChildrenFromSnapshot } = await import("./swarm.js");
    const s = {
      sessionId: "s1",
      status: "running",
      goal: "g",
      waves: {
        "1": {
          waveIndex: 1,
          size: 1,
          children: [{
            childIndex: 1,
            specialist: "researcher",
            taskPreview: "live-known task",
            phase: "started",
            childSessionId: "child-live",
            pendingApproval: { approvalId: "live-appr", toolName: "process_exec", preview: "cargo test", childSessionId: "child-live" },
          }],
        },
      },
      seq: 0,
    };
    hydrateChildrenFromSnapshot(s, [{
      child_index: 1,
      wave_index: 1,
      child_session_id: "child-snap",
      specialist: "researcher",
      task: "snapshot task",
      status: "started",
      tool_timeline: [{ name: "grep", summary: "grep todo", success: true }],
      pending_approval: { approvalId: "snap-appr", toolName: "read", preview: "x", childSessionId: "child-snap" },
    }]);
    const child = s.waves["1"].children[0];
    // Live values win: task, session id, and the live approval are kept.
    expect(child.taskPreview).toBe("live-known task");
    expect(child.childSessionId).toBe("child-live");
    expect(child.pendingApproval.approvalId).toBe("live-appr");
    // Absent fields are filled.
    expect(child.toolTimeline).toHaveLength(1);
    expect(child.toolTimeline[0].name).toBe("grep");
    expect(s.waves["1"].children).toHaveLength(1);
  });

  it("settles a live card from a terminal snapshot status (missed terminal frame)", async () => {
    const { hydrateChildrenFromSnapshot } = await import("./swarm.js");
    const s = {
      sessionId: "s1",
      status: "running",
      goal: "g",
      waves: {
        "1": {
          waveIndex: 1,
          size: 3,
          children: [
            {
              childIndex: 1, specialist: "a", taskPreview: "t1", phase: "started",
              childSessionId: "c1", activeTool: { toolCallId: "x", name: "read", summary: "read a file" },
            },
            { childIndex: 2, specialist: "b", taskPreview: "t2", phase: "completed", childSessionId: "c2" },
            { childIndex: 3, specialist: "c", taskPreview: "t3", phase: "started", childSessionId: "c3" },
          ],
        },
      },
      seq: 0,
    };
    hydrateChildrenFromSnapshot(s, [
      { child_index: 1, wave_index: 1, status: "completed", child_session_id: "c1" },
      // A still-live snapshot status never downgrades a settled card.
      { child_index: 2, wave_index: 1, status: "started", child_session_id: "c2" },
      // A started snapshot leaves a live card live.
      { child_index: 3, wave_index: 1, status: "started", child_session_id: "c3" },
    ]);
    const [first, second, third] = s.waves["1"].children;
    expect(first.phase).toBe("completed");
    expect(first.activeTool).toBeNull();
    expect(second.phase).toBe("completed");
    expect(third.phase).toBe("started");
  });

  it("clears nothing when the snapshot reports no pending approval (resolved elsewhere)", async () => {
    const { hydrateChildrenFromSnapshot } = await import("./swarm.js");
    const s = emptyWavesState();
    // First poll: child waiting on approval.
    hydrateChildrenFromSnapshot(s, [{
      child_index: 1, wave_index: 1, child_session_id: "c1", specialist: "r", task: "t",
      status: "started", pending_approval: { approvalId: "a1", toolName: "read", preview: "p", childSessionId: "c1" },
    }]);
    expect(s.waves["1"].children[0].pendingApproval.approvalId).toBe("a1");
    // Second poll after the broker row resolved: the snapshot no longer
    // reports a pending approval. Hydration leaves existing state alone (the
    // live approval_resolved event clears it); this documents that the
    // snapshot never resurrects a resolved card.
    hydrateChildrenFromSnapshot(s, [{
      child_index: 1, wave_index: 1, child_session_id: "c1", specialist: "r", task: "t",
      status: "started",
    }]);
    // Not overwritten with null — the in-memory card persists until the
    // approval_resolved event or run completion clears it.
    expect(s.waves["1"].children[0].pendingApproval).not.toBeNull();
  });
});

describe("launchSwarm", () => {
  it("enters launching state, clears the draft, fires POST, then opens subscription", async () => {
    const { launchSwarm } = await import("./swarm.js");
    const { setAgentsMode } = await import("./core.js");
    state.drafts = { s1: "decompose this goal" };
    setAgentsMode("swarm", "s1");

    const promise = launchSwarm("decompose this goal");
    // The launching state is set synchronously before the POST fires.
    await vi.waitFor(() => expect(state.swarm).not.toBeNull());
    expect(state.swarm.status).toBe("launching");
    expect(state.swarm.sessionId).toBe("s1");
    expect(state.swarm.goal).toBe("decompose this goal");
    expect(state.drafts.s1).toBe("");

    // Resolve the POST with a 202 body — the run id is captured and the
    // subscription opens against the per-run events path.
    resolveSwarmPost?.({ status: 202, body: JSON.stringify({ swarm_run_id: "run-1", session_id: "s1", status: "queued" }) });
    await vi.waitFor(() => expect(channel).not.toBeNull());
    expect(state.swarm.swarmRunId).toBe("run-1");

    // Deliver a terminal event through the channel so the run finalizes.
    channel.onmessage({ type: "completed", payload: { swarm_run_id: "run-1", status: "completed", tokens_used: 100, duration_ms: 50 } });
    await promise;
    expect(state.swarm.status).toBe("completed");
  });

  it("launches with the model selected for the current session", async () => {
    const { launchSwarm } = await import("./swarm.js");
    state.sessions = [{ session_id: "s1", agent_id: "planner" }];
    state.fleet = { selected_agent_id: "different-default" };

    const promise = launchSwarm("delegate this");
    await vi.waitFor(() => expect(state.swarm).not.toBeNull());
    const request = invokeMock.mock.calls.find(([cmd, opts]) => cmd === "gateway_request" && opts.path.endsWith("/swarm"));
    expect(JSON.parse(request[1].body).agent).toBe("planner");
    resolveSwarmPost?.({ status: 202, body: JSON.stringify({ swarm_run_id: "run-2", session_id: "s1", status: "queued" }) });
    await vi.waitFor(() => expect(channel).not.toBeNull());
    channel.onmessage({ type: "completed", payload: { status: "completed" } });
    await promise;
  });

  it("pins the stored worker roster on the launch; pins the two-model default when nothing is stored", async () => {
    const { launchSwarm, swarmWorkerRoster, setSwarmWorkerRoster } = await import("./swarm.js");
    state.sessions = [{ session_id: "s1", agent_id: "planner" }];
    state.providerConfig = { providers: [
      { agent_id: "planner", model: "p", role: "big" },
      { agent_id: "grug", model: "g", role: "small" },
      { agent_id: "grug2", model: "g2", role: "small" },
      { agent_id: "grug3", model: "g3", role: "small" },
    ] };

    // A curated roster rides on the POST so the gateway only delegates to the
    // checked Small Brains.
    setSwarmWorkerRoster(["grug2"], "s1");
    expect(swarmWorkerRoster("s1")).toEqual(["grug2"]);
    let promise = launchSwarm("delegate this");
    await vi.waitFor(() => expect(state.swarm).not.toBeNull());
    let request = invokeMock.mock.calls.find(([cmd, opts]) => cmd === "gateway_request" && opts.path.endsWith("/swarm"));
    expect(JSON.parse(request[1].body).workers).toEqual(["grug2"]);
    resolveSwarmPost?.({ status: 202, body: JSON.stringify({ swarm_run_id: "run-w", session_id: "s1", status: "queued" }) });
    await vi.waitFor(() => expect(channel).not.toBeNull());
    channel.onmessage({ type: "completed", payload: { status: "completed" } });
    await promise;

    // No stored selection → the two-model default resolves (first two Small
    // Brains) and is PINNED on the POST; an omitted field would mean "every
    // Small Brain" gateway-side.
    state.swarm = null;
    state.swarmWorkerRosters = {};
    promise = launchSwarm("delegate again");
    await vi.waitFor(() => expect(state.swarm).not.toBeNull());
    request = invokeMock.mock.calls.filter(([cmd, opts]) => cmd === "gateway_request" && opts.path.endsWith("/swarm")).pop();
    expect(JSON.parse(request[1].body).workers).toEqual(["grug", "grug2"]);
    resolveSwarmPost?.({ status: 202, body: JSON.stringify({ swarm_run_id: "run-w2", session_id: "s1", status: "queued" }) });
    await vi.waitFor(() => expect(channel).not.toBeNull());
    channel.onmessage({ type: "completed", payload: { status: "completed" } });
    await promise;
  });

  it("rejects a second launch while one is active", async () => {
    const { launchSwarm } = await import("./swarm.js");
    state.swarm = { sessionId: "s1", status: "running", goal: "g", waves: {}, seq: 0 };
    await launchSwarm("another goal");
    expect(state.error).toMatch(/stop the current swarm/i);
    // The active run is untouched.
    expect(state.swarm.goal).toBe("g");
  });

  it("finalizes failed when the POST rejects", async () => {
    const { launchSwarm } = await import("./swarm.js");
    const { setAgentsMode } = await import("./core.js");
    state.drafts = { s1: "goal" };
    setAgentsMode("swarm", "s1");

    const promise = launchSwarm("goal");
    await vi.waitFor(() => expect(state.swarm).not.toBeNull());
    expect(state.swarm.status).toBe("launching");

    // The POST rejects (non-2xx, network error, etc.).
    resolveSwarmPost?.(Promise.reject(new Error("gateway 500")));
    await promise;

    expect(state.swarm.status).toBe("failed");
    expect(state.swarm.error).toMatch(/gateway 500/);
    expect(state.swarm.completedAt).toBeGreaterThan(0);
  });

  it("records subscribeError but still completes when only the subscription fails", async () => {
    const { launchSwarm } = await import("./swarm.js");
    const { setAgentsMode } = await import("./core.js");
    state.drafts = { s1: "goal" };
    setAgentsMode("swarm", "s1");

    const promise = launchSwarm("goal");
    await vi.waitFor(() => expect(state.swarm).not.toBeNull());

    // Resolve the POST with 202 (the run starts on the gateway). The
    // subscription opens but immediately rejects (e.g. the SSE endpoint is
    // unreachable). The poll fallback or the channel's error path should
    // still let the run finalize — here we simulate a completed snapshot
    // arriving via the poll.
    resolveSwarmPost?.({ status: 202, body: JSON.stringify({ swarm_run_id: "run-3", session_id: "s1", status: "queued" }) });
    // Wait for the subscribe invoke to fire, then let it reject.
    await vi.waitFor(() => expect(channel).not.toBeNull());
    // The subscription failed — simulate the error landing via the channel.
    channel.onmessage({ type: "error", message: "sse refused", category: "network" });
    // The run is still active; deliver a completed event through a fresh
    // channel emission (simulating the snapshot poll's effect).
    channel.onmessage({ type: "completed", payload: { status: "completed", tokens_used: 1, duration_ms: 2 } });
    await promise;

    expect(state.swarm.status).toBe("completed");
    expect(state.swarm.subscribeError).toMatch(/sse refused/);
  });
});

describe("launchSwarm — POST-fail path", () => {
  it("finalizes failed and surfaces an error when the POST rejects", async () => {
    const { launchSwarm } = await import("./swarm.js");
    const { setAgentsMode } = await import("./core.js");
    setAgentsMode("swarm", "s1");
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "swarm_subscribe") return Promise.reject(new Error("sse refused"));
      if (cmd === "gateway_request" && typeof opts?.path === "string" && opts.path.endsWith("/swarm")) {
        return Promise.reject(new Error("gateway 500"));
      }
      return Promise.resolve("{}");
    });
    await launchSwarm("goal");
    expect(state.swarm.status).toBe("failed");
    expect(state.swarm.completedAt).toBeGreaterThan(0);
  });
});

describe("rapid event burst", () => {
  it("folds 20 synchronous progress events into the correct final wave shape", async () => {
    const { handleSwarmEvent } = await import("./swarm.js");
    state.swarm = { sessionId: "s1", status: "running", goal: "g", waves: {}, seq: 0, expanded: {} };
    // 4 waves × 5 children each, started→completed transitions.
    for (let wave = 1; wave <= 4; wave += 1) {
      for (let child = 1; child <= 5; child += 1) {
        handleSwarmEvent({ type: "progress", payload: progress({ wave_index: wave, child_index: child, wave_size: 5, phase: "started", specialist: `s${child}` }) });
        handleSwarmEvent({ type: "progress", payload: progress({ wave_index: wave, child_index: child, phase: "completed" }) });
      }
    }
    // The rAF render throttle must not drop state — every event landed.
    expect(Object.keys(state.swarm.waves)).toEqual(["1", "2", "3", "4"]);
    for (let wave = 1; wave <= 4; wave += 1) {
      expect(state.swarm.waves[String(wave)].children).toHaveLength(5);
      expect(state.swarm.waves[String(wave)].children.every((c) => c.phase === "completed")).toBe(true);
      expect(state.swarm.waves[String(wave)].children.map((c) => c.childIndex)).toEqual([1, 2, 3, 4, 5]);
    }
    // seq bumped on every event: 4 waves × 5 children × 2 transitions = 40.
    expect(state.swarm.seq).toBe(40);
  });
});

describe("background-refresh guard", () => {
  it("preserves an active swarm across a loadSession() history refresh", async () => {
    const { loadSession } = await import("../api.js");
    state.swarm = {
      sessionId: "s1", status: "running", goal: "decompose this", waves: { "1": { waveIndex: 1, size: 2, children: [{ childIndex: 1, specialist: "x", taskPreview: "y", phase: "started" }] } },
      seq: 7, startedAt: 1000, completedAt: null, tokensUsed: null, durationMs: null, expanded: {},
    };
    const snapshot = JSON.parse(JSON.stringify({ ...state.swarm, startedAt: 1000 }));
    // loadSession overwrites state.history + state.oxloop but must not touch
    // state.swarm (the guard the render signature relies on).
    await loadSession();
    expect(state.swarm).not.toBeNull();
    expect(state.swarm.status).toBe("running");
    expect(state.swarm.goal).toBe(snapshot.goal);
    expect(state.swarm.waves["1"].children).toHaveLength(1);
    expect(state.swarm.seq).toBe(7);
  });
});

describe("toggleChildExpand", () => {
  beforeEach(() => { state.selectedSessionId = "big-1"; });
  it("lazily loads a child's receipt on expand and caches it", async () => {
    const { toggleChildExpand } = await import("./swarm.js");
    state.swarm = { sessionId: "big-1", status: "completed", goal: "g", seq: 0, expanded: {},
      waves: { "1": { waveIndex: 1, size: 1, children: [{ childIndex: 1, specialist: "researcher", taskPreview: "x", phase: "completed", childSessionId: "child-1" }] } } };
    state.sessions = [{ session_id: "child-1", title: "swarm child: researcher", preview: "did the thing", parent_session_id: "big-1", wave_index: 1 }];
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "gateway_request" && opts?.path?.includes("session_id=child-1")) {
        return Promise.resolve(JSON.stringify({ receipts: [{ receipt_id: "rec-1" }] }));
      }
      if (cmd === "gateway_request" && opts?.path?.endsWith("/receipts/rec-1")) {
        return Promise.resolve(JSON.stringify({ receipt: { receipt_id: "rec-1", final_response: "found 2 issues", total_tokens: 300, total_tool_calls: 2, duration_ms: 8000, model: "qwen2.5" } }));
      }
      return Promise.resolve("{}");
    });

    await toggleChildExpand("1", 1);
    const entry = state.swarm.expanded["1:1"];
    expect(entry).toBeDefined();
    expect(entry.loading).toBe(false);
    expect(entry.receipt?.final_response).toBe("found 2 issues");

    // Toggling again collapses (drops the cache).
    await toggleChildExpand("1", 1);
    expect(state.swarm.expanded["1:1"]).toBeUndefined();
  });

  it("records an error when the child session can't be resolved", async () => {
    const { toggleChildExpand } = await import("./swarm.js");
    state.swarm = { sessionId: "big-1", status: "completed", goal: "g", waves: {}, seq: 0, expanded: {} };
    state.sessions = []; // no children linked to big-1
    await toggleChildExpand("1", 1);
    expect(state.swarm.expanded["1:1"].error).toMatch(/Child session not found/);
  });
});

describe("isSwarmActive", () => {
  it("is true while launching or running, false otherwise", async () => {
    const { isSwarmActive } = await import("./swarm.js");
    state.swarm = null;
    expect(isSwarmActive("s1")).toBe(false);
    state.swarm = { sessionId: "s1", status: "launching", waves: {}, seq: 0 };
    expect(isSwarmActive("s1")).toBe(true);
    state.swarm = { sessionId: "s1", status: "running", waves: {}, seq: 0 };
    expect(isSwarmActive("s1")).toBe(true);
    state.swarm = { sessionId: "s1", status: "completed", waves: {}, seq: 0 };
    expect(isSwarmActive("s1")).toBe(false);
  });

  it("is scoped to the given session", async () => {
    const { isSwarmActive } = await import("./swarm.js");
    state.swarm = { sessionId: "s1", status: "running", waves: {}, seq: 0 };
    expect(isSwarmActive("s2")).toBe(false);
  });
});

describe("swarmWorkerCount — clamped to the gateway's live bounds", () => {
  beforeEach(() => {
    state.swarmConfig = null;
    state.swarmWorkerCounts = {};
    state.grugRosters = {};
  });

  it("clamps a stale stored count down to the live max_workers", async () => {
    const { swarmWorkerCount } = await import("./swarm.js");
    state.swarmConfig = { max_workers: 12, default_workers: 4 };
    state.swarmWorkerCounts = { s1: 20 };
    // The gateway clamps the launch to [2, max_workers] — the knob must show
    // the same number the run will actually use, not "20" beside "2–12".
    expect(swarmWorkerCount("s1")).toBe(12);
  });

  it("keeps an explicit stored 1 (the single-child swarm the gateway accepts)", async () => {
    const { swarmWorkerCount } = await import("./swarm.js");
    state.swarmConfig = { max_workers: 12, default_workers: 4 };
    state.swarmWorkerCounts = { s1: 1 };
    expect(swarmWorkerCount("s1")).toBe(1);
  });

  it("keeps in-range stored counts as-is", async () => {
    const { swarmWorkerCount } = await import("./swarm.js");
    state.swarmConfig = { max_workers: 12, default_workers: 4 };
    state.swarmWorkerCounts = { s1: 5 };
    expect(swarmWorkerCount("s1")).toBe(5);
  });

  it("persists an explicit count above 1000 within the gateway ceiling", async () => {
    const { setSwarmWorkerCount, swarmWorkerCount } = await import("./swarm.js");
    state.swarmConfig = { max_workers: 2048, default_workers: 3 };
    setSwarmWorkerCount(1500, "s1");
    expect(swarmWorkerCount("s1")).toBe(1500);
  });

  it("falls back to the built-in 64 cap before the settings load", async () => {
    const { swarmWorkerCount } = await import("./swarm.js");
    state.swarmWorkerCounts = { s1: 70 };
    expect(swarmWorkerCount("s1")).toBe(64);
    state.swarmWorkerCounts = { s1: 5 };
    expect(swarmWorkerCount("s1")).toBe(5);
  });

  it("defaults to 4 with no stored count and no settings loaded", async () => {
    const { swarmWorkerCount } = await import("./swarm.js");
    expect(swarmWorkerCount("s1")).toBe(4);
  });

  it("honors the configured default_workers when no count is stored", async () => {
    // The operator's [swarm] default_workers is the gateway's own unwrap_or
    // default — the stepper must show it, not a hardcoded 4.
    const { swarmWorkerCount } = await import("./swarm.js");
    state.swarmConfig = { max_workers: 12, default_workers: 8 };
    expect(swarmWorkerCount("s1")).toBe(8);
    // The default is clamped to the same live bounds as stored counts.
    state.swarmConfig = { max_workers: 6, default_workers: 20 };
    expect(swarmWorkerCount("s1")).toBe(6);
    state.swarmConfig = { max_workers: 12, default_workers: 1 };
    expect(swarmWorkerCount("s1")).toBe(2);
  });

  it("prefers a stored count over the configured default", async () => {
    const { swarmWorkerCount } = await import("./swarm.js");
    state.swarmConfig = { max_workers: 12, default_workers: 8 };
    state.swarmWorkerCounts = { s1: 5 };
    expect(swarmWorkerCount("s1")).toBe(5);
  });

  it("prefers the server roster's worker_count once it is hydrated", async () => {
    // The server roster is what delegated waves read; the stored local count
    // is only a cache and must not outrank it.
    const { swarmWorkerCount } = await import("./swarm.js");
    state.swarmConfig = { max_workers: 12, default_workers: 8 };
    state.swarmWorkerCounts = { s1: 5 };
    state.grugRosters = { s1: { roster: { worker_count: 9 } } };
    expect(swarmWorkerCount("s1")).toBe(9);
    // No server count → the stored local count still drives the knob.
    state.grugRosters = { s1: { roster: {} } };
    expect(swarmWorkerCount("s1")).toBe(5);
  });
});

describe("refreshWaveBoard — the operator's read side of the wave board", () => {
  const boardBody = (waves) => ({ status: 200, body: JSON.stringify({ session_id: "s1", waves }) });

  it("folds fetched waves into s.board and bumps the render seq", async () => {
    const { refreshWaveBoard } = await import("./swarm.js");
    const s = { sessionId: "s1", board: null, seq: 0 };
    state.swarm = s;
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "gateway_request" && opts?.path?.endsWith("/swarm/board")) {
        return Promise.resolve(boardBody([
          { wave: 0, notes: [{ seq: 1, author: "worker-1", at: "2026-08-25T10:00:00Z", message: "claiming src/foo.rs" }] },
        ]));
      }
      return Promise.resolve({ status: 200, body: "{}" });
    });
    await refreshWaveBoard(s);
    expect(s.board).toHaveLength(1);
    expect(s.board[0].notes[0].message).toBe("claiming src/foo.rs");
    expect(s.seq).toBe(1);
    // The fetch hit the session-scoped board route.
    const call = invokeMock.mock.calls.find(([, opts]) => opts?.path?.includes("/swarm/board"));
    expect(call).toBeTruthy();
  });

  it("keeps an empty board a valid state and re-renders only on change", async () => {
    const { refreshWaveBoard } = await import("./swarm.js");
    const s = { sessionId: "s1", board: null, seq: 0 };
    state.swarm = s;
    invokeMock.mockImplementation(() => Promise.resolve(boardBody([])));
    await refreshWaveBoard(s);
    // No wave live: empty array, one render (null → [] is a change).
    expect(s.board).toEqual([]);
    expect(s.seq).toBe(1);
    // Second poll with the same content: no further render churn.
    await refreshWaveBoard(s);
    expect(s.seq).toBe(1);
  });
});

describe("run poll silence lease — the Wave channel feed survives long swarms", () => {
  const runningSnap = (children) => ({ status: "running", children });

  const armWithMocks = async (snapshotFor, boardFor) => {
    const { armRunPoll } = await import("./swarm.js");
    state.swarm = {
      sessionId: "s1", swarmRunId: "run-1", status: "running", seq: 0,
      waves: {}, todos: [], board: null, startedAt: Date.now(),
    };
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "gateway_request") {
        const calls = invokeMock.mock.calls.filter(([c]) => c === "gateway_request").length;
        if (opts?.path?.endsWith("/swarm/board")) {
          return Promise.resolve({ status: 200, body: JSON.stringify(boardFor(calls)) });
        }
        if (opts?.path?.includes("/swarm/runs/run-1")) {
          return Promise.resolve({ status: 200, body: JSON.stringify(snapshotFor(calls)) });
        }
        return Promise.resolve({ status: 200, body: "{}" }); // todos etc.
      }
      return Promise.resolve({ status: 200, body: "{}" });
    });
    armRunPoll("s1", "run-1");
  };

  const snapshotFetches = () =>
    invokeMock.mock.calls.filter(([, opts]) => opts?.path?.includes("/swarm/runs/run-1")).length;

  beforeEach(() => {
    vi.useFakeTimers();
  });

  afterEach(async () => {
    // Retire any live poll BEFORE the next test installs a fresh fake clock.
    // The poller's handle is module-level: a test that ends with its interval
    // still live leaves that interval armed on the clock this test is tearing
    // down, and the next test's `armRunPoll` then takes the idempotent
    // same-(session, run) early return — so no interval exists on the NEW
    // clock and the poll never ticks (`expected 0 to be greater than 0`). The
    // advance past the lease is what turns "live at the end of a test" into
    // "retired", which is the state the next test needs.
    await vi.advanceTimersByTimeAsync(11 * 60 * 1000);
    vi.useRealTimers();
  });

  it("finalizes an interrupted snapshot as interrupted, not completed", async () => {
    // A gateway restart marks the run interrupted (recovery.rs) — that must
    // survive into the summary instead of rendering "Swarm completed".
    await armWithMocks(
      () => ({ status: "interrupted", children: [], result: { error: "Gateway restarted while the run was active" } }),
      () => [],
    );
    await vi.advanceTimersByTimeAsync(3100);
    expect(state.swarm.status).toBe("interrupted");
    expect(state.swarm.error).toMatch(/Gateway restarted/);
  });

  it("keeps polling a paused run instead of finalizing it", async () => {
    // Supervisor paused is non-terminal — the operator can resume the run, so
    // the snapshot must not settle it as a finished swarm.
    await armWithMocks(() => ({ status: "paused", children: [] }), () => []);
    await vi.advanceTimersByTimeAsync(3100);
    expect(state.swarm.status).toBe("running");
    const fetches = snapshotFetches();
    expect(fetches).toBeGreaterThan(0);
    await vi.advanceTimersByTimeAsync(3100);
    expect(snapshotFetches()).toBeGreaterThan(fetches);
  });

  it("keeps polling past 10 minutes while observable state keeps changing", async () => {    // The old absolute cap killed the loop at 10 min regardless; the lease
    // renews on change, so a legitimately long swarm keeps its feed.
    let phase = "started";
    // The board note is the ONLY in-fingerprint renewal in this fixture, so its
    // arrival time IS the lease's start: it must land far enough before the
    // window below that the retirement (note + the 10-minute lease) sits well
    // past it. At `calls > 60` (~20 ticks ≈ 1 min) the retirement fell at
    // ~11.1 min — the final assertion then lived on the two ticks in that
    // 0.1-minute sliver, and a loaded full-suite run lost them (215 vs 215
    // twice over). ~100 ticks ≈ 5 min leaves the whole minute to spare.
    await armWithMocks(
      () => runningSnap([{ child_index: 1, wave_index: 1, specialist: "grug", status: "running" }]),
      (calls) => ({ session_id: "s1", waves: calls > 300 ? [{ wave: 0, notes: [{ seq: 1, author: "w1", at: "2026-08-25T10:00:00Z", message: "still working" }] }] : [] }),
    );
    // Simulate ongoing change: flip the child's snapshot phase at ~5 min —
    // the fingerprint sees the board note land mid-window too.
    setTimeout(() => { phase = "completed"; }, 5 * 60 * 1000);
    await vi.advanceTimersByTimeAsync(11 * 60 * 1000);
    const fetches = snapshotFetches();
    expect(fetches).toBeGreaterThan(10 * 60 / 1000 / 3 - 5, "poll alive past the old 10-min cap");
    // And it is STILL fetching after another minute — no retirement.
    await vi.advanceTimersByTimeAsync(60 * 1000);
    expect(snapshotFetches()).toBeGreaterThan(fetches);
  });

  it("retires after 10 minutes of unchanging observable state", async () => {
    await armWithMocks(
      () => runningSnap([{ child_index: 1, wave_index: 1, specialist: "grug", status: "running" }]),
      () => ({ session_id: "s1", waves: [] }),
    );
    await vi.advanceTimersByTimeAsync(10 * 60 * 1000 + 30 * 1000);
    const frozen = snapshotFetches();
    expect(frozen).toBeGreaterThan(0);
    // No further fetches: the silence lease retired the poll.
    await vi.advanceTimersByTimeAsync(30 * 1000);
    expect(snapshotFetches()).toBe(frozen);
  });

  it("re-arms a retired poll when SSE progress fires (phase transition = life)", async () => {
    await armWithMocks(
      () => runningSnap([{ child_index: 1, wave_index: 1, specialist: "grug", status: "running" }]),
      () => ({ session_id: "s1", waves: [] }),
    );
    await vi.advanceTimersByTimeAsync(10 * 60 * 1000 + 30 * 1000);
    const retired = snapshotFetches();
    // The SSE stream delivers a phase transition after retirement.
    const { handleSwarmEvent } = await import("./swarm.js");
    handleSwarmEvent({ type: "progress", payload: { wave_index: 1, child_index: 1, wave_size: 1, phase: "completed", specialist: "grug", task_preview: "t" } });
    await vi.advanceTimersByTimeAsync(3 * 1000);
    expect(snapshotFetches()).toBeGreaterThan(retired, "progress re-armed the poll");
  });

  it("re-arms a retired poll when a child activity event arrives (the ingestActivity mirror)", async () => {
    // The child activity events (tool_started/tool_completed/approval_*)
    // prove the run is alive exactly like progress transitions do, and their
    // mutations never change the poll's fingerprint fields — so a child
    // grinding one tool through the whole lease retires the feed mid-phase.
    // This pins the ingestActivity re-arm (the #752 router mirror).
    const { handleSwarmEvent } = await import("./swarm.js");
    await armWithMocks(
      () => runningSnap([{ child_index: 1, wave_index: 1, specialist: "grug", status: "running" }]),
      () => ({ session_id: "s1", waves: [] }),
    );
    // `ingestActivity` resolves children from existing wave state (it does
    // not create a wave like ingestProgress does) — seed the wave the
    // runningSnap child belongs to so the activity event reaches its tail.
    state.swarm.waves = {
      1: { waveIndex: 1, size: 1, children: [{ childIndex: 1, specialist: "grug", phase: "started", childSessionId: null, toolTimeline: [], pendingApproval: null }] },
    };
    await vi.advanceTimersByTimeAsync(10 * 60 * 1000 + 30 * 1000);
    const retired = snapshotFetches();
    // A child starts a tool — the activity stream proves the run is alive.
    handleSwarmEvent({
      type: "activity",
      payload: {
        swarm: { wave_index: 1, child_index: 1, worker_slot: 0, profile_id: "grug" },
        activity: { type: "tool_started", tool_name: "apply_patch", tool_call_id: "tc-1" },
      },
    });
    await vi.advanceTimersByTimeAsync(3 * 1000);
    expect(snapshotFetches()).toBeGreaterThan(retired, "child activity re-armed the poll");
  });
});

describe("child launch dials (sandbox + apply policy)", () => {
  it("defaults to inherit-sandbox and agent-applies; setters persist per session", async () => {
    const { swarmChildSandbox, setSwarmChildSandbox, swarmApplyPolicy, setSwarmApplyPolicy } = await import("./swarm.js");
    state.selectedSessionId = "s1";
    expect(swarmChildSandbox("s1")).toBe("");
    expect(swarmApplyPolicy("s1")).toBe("agent");

    setSwarmChildSandbox("full-access", "s1");
    setSwarmApplyPolicy("manual", "s1");
    expect(swarmChildSandbox("s1")).toBe("full-access");
    expect(swarmApplyPolicy("s1")).toBe("manual");
    expect(JSON.parse(localStorage.getItem("oxagent.swarmChildSandbox"))).toEqual({ s1: "full-access" });
    expect(JSON.parse(localStorage.getItem("oxagent.swarmApplyPolicy"))).toEqual({ s1: "manual" });

    // Per-session: another session is untouched; an unknown value falls back.
    expect(swarmChildSandbox("s2")).toBe("");
    setSwarmChildSandbox("yolo", "s2");
    expect(swarmChildSandbox("s2")).toBe("");
    setSwarmApplyPolicy("sometimes", "s2");
    expect(swarmApplyPolicy("s2")).toBe("agent");
  });

  it("launch body carries the dials only when armed", async () => {
    const { launchSwarm, setSwarmChildSandbox, setSwarmApplyPolicy } = await import("./swarm.js");
    const { setAgentsMode } = await import("./core.js");
    state.drafts = { s1: "goal" };
    setAgentsMode("swarm", "s1");
    // The state singleton survives across tests in this file — clear any
    // dials an earlier test armed for s1.
    state.swarmChildSandbox = {};
    state.swarmApplyPolicy = {};

    // Nothing armed: neither key appears.
    let promise = launchSwarm("goal one");
    await vi.waitFor(() => expect(state.swarm).not.toBeNull());
    let request = invokeMock.mock.calls.filter(([cmd, opts]) => cmd === "gateway_request" && opts.path.endsWith("/swarm")).pop();
    let body = JSON.parse(request[1].body);
    expect(body.sandbox_mode).toBeUndefined();
    expect(body.apply_policy).toBeUndefined();
    resolveSwarmPost?.({ status: 202, body: JSON.stringify({ swarm_run_id: "run-a", session_id: "s1", status: "queued" }) });
    await vi.waitFor(() => expect(channel).not.toBeNull());
    channel.onmessage({ type: "completed", payload: { status: "completed" } });
    await promise;

    // Both armed: both keys ride the launch.
    setSwarmChildSandbox("full-access", "s1");
    setSwarmApplyPolicy("manual", "s1");
    promise = launchSwarm("goal two");
    await vi.waitFor(() => expect(state.swarm?.goal).toBe("goal two"));
    request = invokeMock.mock.calls.filter(([cmd, opts]) => cmd === "gateway_request" && opts.path.endsWith("/swarm")).pop();
    body = JSON.parse(request[1].body);
    expect(body.sandbox_mode).toBe("full-access");
    expect(body.apply_policy).toBe("manual");
    resolveSwarmPost?.({ status: 202, body: JSON.stringify({ swarm_run_id: "run-b", session_id: "s1", status: "queued" }) });
    await vi.waitFor(() => expect(channel).not.toBeNull());
    channel.onmessage({ type: "completed", payload: { status: "completed" } });
    await promise;
  });
});

describe("swarm launch defaults inherit the thread's access", () => {
  beforeEach(() => {
    state.swarmApprovalPolicies = {};
    state.swarmChildSandbox = {};
    state.approvalPolicies = {};
    state.fullAccess = {};
    state.swarmConfig = null;
  });

  // The state singleton survives across suites — leave the inheritance
  // inputs cleared so later snapshots don't suddenly go full-access.
  afterEach(() => {
    state.approvalPolicies = {};
    state.fullAccess = {};
    state.swarmConfig = null;
  });

  it("approval policy falls back to the session's effective policy, then the gateway default", async () => {
    const { swarmApprovalPolicy } = await import("./swarm.js");
    // Nothing known anywhere: the terminal fallback stays "workspace".
    expect(swarmApprovalPolicy("s1")).toBe("workspace");

    // The thread's own pill is the first fallback — an unattended thread's
    // swarm must not restart at "workspace" and tap the operator for every
    // network exec.
    state.approvalPolicies = { s1: { value: "unattended", default: "prompt" } };
    expect(swarmApprovalPolicy("s1")).toBe("unattended");

    // No session mirror: the gateway's [swarm] default_approval_policy.
    state.approvalPolicies = {};
    state.swarmConfig = { default_approval_policy: "unattended" };
    expect(swarmApprovalPolicy("s1")).toBe("unattended");

    // An explicit pick outranks every fallback.
    state.swarmApprovalPolicies = { s1: "workspace" };
    expect(swarmApprovalPolicy("s1")).toBe("workspace");
  });

  it("a Full Access thread's children inherit full-access until the dial is touched", async () => {
    const { swarmChildSandbox, setSwarmChildSandbox } = await import("./swarm.js");
    state.fullAccess = { s1: true };
    expect(swarmChildSandbox("s1")).toBe("full-access");

    // An explicit off persists and beats the inheritance.
    setSwarmChildSandbox("", "s1");
    expect(swarmChildSandbox("s1")).toBe("");
    expect(JSON.parse(localStorage.getItem("oxagent.swarmChildSandbox"))).toEqual({ s1: "" });

    // A session without Full Access inherits nothing.
    expect(swarmChildSandbox("s2")).toBe("");
  });
});

describe("live wave-note folds — the board's SSE push", () => {
  beforeEach(() => {
    state.swarm = {
      sessionId: "s1", swarmRunId: "run-1", status: "running", seq: 0,
      waves: { "1": { waveIndex: 1, size: 1, children: [{ childIndex: 1, specialist: "grug", phase: "started", childSessionId: null }] } },
      board: [], boardHistorical: false, startedAt: Date.now(), expanded: {},
    };
  });

  it("folds a swarm.wave_note frame (operator steer / board post) into the feed", async () => {
    const { handleSwarmEvent } = await import("./swarm.js");
    handleSwarmEvent({
      type: "wave_note",
      payload: {
        session_id: "s1", swarm_run_id: "run-1", wave: 1,
        note: { seq: 3, author: "operator", at: "2026-08-25T10:00:00Z", message: "use bar instead" },
      },
    });
    expect(state.swarm.board).toHaveLength(1);
    expect(state.swarm.board[0].wave).toBe(1);
    expect(state.swarm.board[0].notes).toHaveLength(1);
    expect(state.swarm.board[0].notes[0].message).toBe("use bar instead");
    expect(state.swarm.boardHistorical).toBe(false);
    expect(state.swarm.seq).toBe(1);
  });

  it("dedupes a note that arrives both live and on the next snapshot poll", async () => {
    const { handleSwarmEvent, refreshWaveBoard } = await import("./swarm.js");
    handleSwarmEvent({
      type: "wave_note",
      payload: { session_id: "s1", swarm_run_id: "run-1", wave: 1, note: { seq: 1, author: "worker 1 (grug)", at: null, message: "claiming src/a.rs" } },
    });
    // The poll returns the same note (server truth) — no duplicate row.
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "gateway_request" && opts?.path?.endsWith("/swarm/board")) {
        return Promise.resolve({
          status: 200,
          body: JSON.stringify({ session_id: "s1", waves: [{ wave: 1, notes: [{ seq: 1, author: "worker 1 (grug)", at: null, message: "claiming src/a.rs" }] }] }),
        });
      }
      return Promise.resolve({ status: 200, body: "{}" });
    });
    await refreshWaveBoard(state.swarm);
    expect(state.swarm.board[0].notes).toHaveLength(1);
  });

  it("folds a child's wave_note_posted activity into the feed via the swarm ref", async () => {
    const { handleSwarmEvent } = await import("./swarm.js");
    handleSwarmEvent({
      type: "activity",
      payload: {
        session_id: "child-1", run_id: "child-run-1",
        swarm: { swarm_run_id: "run-1", wave_index: 1, child_index: 1, worker_slot: 1, profile_id: "grug" },
        activity: { type: "wave_note_posted", seq: 2, author: "worker 1 (grug)", at: "2026-08-25T10:01:00Z", message: "contract: load() from src/config.js" },
      },
    });
    expect(state.swarm.board).toHaveLength(1);
    expect(state.swarm.board[0].notes[0].message).toBe("contract: load() from src/config.js");
    expect(state.swarm.board[0].notes[0].author).toBe("worker 1 (grug)");
  });

  it("postWaveNote POSTs the board route and reports whether a wave received it", async () => {
    const { postWaveNote } = await import("./swarm.js");
    const posts = [];
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "gateway_request" && opts?.path?.endsWith("/swarm/board") && opts?.method === "POST") {
        posts.push(JSON.parse(opts.body));
        return Promise.resolve({ status: 200, body: JSON.stringify({ session_id: "s1", posted: true, landings: [] }) });
      }
      return Promise.resolve({ status: 200, body: "{}" });
    });
    const posted = await postWaveNote("  wrap up wave 1  ", "s1");
    expect(posted).toBe(true);
    expect(posts).toEqual([{ message: "  wrap up wave 1  " }]);
    // A no-live-wave response reports false without raising.
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "gateway_request" && opts?.path?.endsWith("/swarm/board") && opts?.method === "POST") {
        return Promise.resolve({ status: 200, body: JSON.stringify({ session_id: "s1", posted: false, landings: [] }) });
      }
      return Promise.resolve({ status: 200, body: "{}" });
    });
    expect(await postWaveNote("anyone?", "s1")).toBe(false);
    // Empty input never fires a request.
    expect(await postWaveNote("   ", "s1")).toBe(false);
    expect(posts).toHaveLength(1);
  });
});

describe("swarmWorkerRoster — resolution precedence and the two-model default", () => {
  beforeEach(() => {
    state.grugRosters = {};
    state.swarmWorkerRosters = {};
    state.providerConfig = { providers: [
      { agent_id: "grug", model: "g", role: "small" },
      { agent_id: "grug2", model: "g2", role: "small" },
      { agent_id: "grug3", model: "g3", role: "small" },
    ] };
  });

  it("falls back to the first two Small Brains when nothing is stored", async () => {
    const { swarmWorkerRoster } = await import("./swarm.js");
    expect(swarmWorkerRoster("s1")).toEqual(["grug", "grug2"]);
  });

  it("resolves to every Small Brain when the server axis is explicitly cleared", async () => {
    const { swarmWorkerRoster } = await import("./swarm.js");
    state.grugRosters = { s1: { roster: { workers: [] } } };
    expect(swarmWorkerRoster("s1")).toEqual(["grug", "grug2", "grug3"]);
  });

  it("prefers a stored server subset, then a legacy localStorage roster, and filters both to existing profiles", async () => {
    const { swarmWorkerRoster } = await import("./swarm.js");
    state.grugRosters = { s1: { roster: { workers: ["grug3", "ghost"] } } };
    expect(swarmWorkerRoster("s1")).toEqual(["grug3"]);
    state.grugRosters = {};
    state.swarmWorkerRosters = { s1: ["grug2", "grug", "ghost"] };
    expect(swarmWorkerRoster("s1")).toEqual(["grug", "grug2"]);
  });

  it("caps at the configured smalls when fewer than two exist", async () => {
    const { swarmWorkerRoster } = await import("./swarm.js");
    state.providerConfig = { providers: [{ agent_id: "only", model: "o", role: "small" }] };
    expect(swarmWorkerRoster("s1")).toEqual(["only"]);
  });
});

describe("per-worker thinking levels", () => {
  beforeEach(() => {
    state.swarmWorkerReasoning = {};
    state.swarmWorkerRosters = {};
    state.swarmChildSandbox = {};
    state.swarmApprovalPolicies = {};
    state.providerConfig = { providers: [
      { agent_id: "grug", model: "g", role: "small" },
      { agent_id: "grug2", model: "g2", role: "small" },
    ] };
  });

  it("stores canonical effort strings per worker and clears on null", async () => {
    const { swarmWorkerReasoningFor, setSwarmWorkerReasoning } = await import("./swarm.js");
    setSwarmWorkerReasoning("grug", "high", "s1");
    expect(swarmWorkerReasoningFor("s1")).toEqual({ grug: "high" });
    expect(JSON.parse(localStorage.getItem("oxagent.swarmWorkerReasoning"))).toEqual({ s1: { grug: "high" } });
    // An unknown effort value is refused, not stored.
    setSwarmWorkerReasoning("grug", "maximum", "s1");
    expect(swarmWorkerReasoningFor("s1")).toEqual({ grug: "high" });
    // null/"" removes the key (back to profile default).
    setSwarmWorkerReasoning("grug", null, "s1");
    expect(swarmWorkerReasoningFor("s1")).toEqual({});
  });

  it("replaces the whole map on Crew load, dropping unknown workers and bad values", async () => {
    const { swarmWorkerReasoningFor, setSwarmWorkerReasoningMap } = await import("./swarm.js");
    setSwarmWorkerReasoningMap({ grug: "low", grug2: "medium", ghost: "high", grug3: "salad" }, "s1");
    expect(swarmWorkerReasoningFor("s1")).toEqual({ grug: "low", grug2: "medium" });
  });

  it("launch payload filters to the roster and collapses to null when empty", async () => {
    const { swarmWorkerReasoningPayload, setSwarmWorkerReasoning, setSwarmWorkerRoster } = await import("./swarm.js");
    setSwarmWorkerReasoning("grug", "high", "s1");
    setSwarmWorkerReasoning("grug2", "low", "s1");
    // A curated roster drops the excluded worker's level from the payload —
    // the gateway validates keys against the resolved roster.
    setSwarmWorkerRoster(["grug"], "s1");
    expect(swarmWorkerReasoningPayload("s1")).toEqual({ grug: "high" });
    setSwarmWorkerReasoning("grug", null, "s1");
    setSwarmWorkerReasoning("grug2", null, "s1");
    expect(swarmWorkerReasoningPayload("s1")).toBeNull();
  });

  it("crewPayloadForSession snapshots the dials in the SwarmPresetPayload shape", async () => {
    const { crewPayloadForSession, setSwarmWorkerReasoning, setSwarmWorkerCount, setSwarmApprovalPolicy, setSwarmApplyPolicy } = await import("./swarm.js");
    setSwarmWorkerCount(4, "s1");
    setSwarmApprovalPolicy("prompt", "s1");
    setSwarmApplyPolicy("manual", "s1");
    setSwarmWorkerReasoning("grug", "medium", "s1");
    state.swarmConfig = { child_channel: false };
    expect(crewPayloadForSession("s1")).toEqual({
      workers: ["grug", "grug2"],
      worker_reasoning: { grug: "medium" },
      worker_count: 4,
      approval_policy: "prompt",
      child_sandbox: null,
      apply_policy: "manual",
      child_channel: false,
    });
    // A full-access dial snapshots as "full-access" (the gateway's save-time
    // validation pairs it with YOLO; the desktop consent still gates the load).
    state.swarmChildSandbox = { s1: "full-access" };
    state.swarmApprovalPolicies = { s1: "unattended" };
    expect(crewPayloadForSession("s1").child_sandbox).toBe("full-access");
  });
});

describe("launchSwarm worker_reasoning", () => {
  beforeEach(() => {
    state.swarmWorkerReasoning = {};
    state.providerConfig = { providers: [
      { agent_id: "planner", model: "p", role: "big" },
      { agent_id: "grug", model: "g", role: "small" },
    ] };
  });

  it("carries explicit per-worker levels on the launch body", async () => {
    const { launchSwarm, setSwarmWorkerReasoning } = await import("./swarm.js");
    setSwarmWorkerReasoning("grug", "high", "s1");
    const promise = launchSwarm("think harder");
    await vi.waitFor(() => expect(state.swarm).not.toBeNull());
    const request = invokeMock.mock.calls.find(([cmd, opts]) => cmd === "gateway_request" && opts.path.endsWith("/swarm"));
    expect(JSON.parse(request[1].body).worker_reasoning).toEqual({ grug: "high" });
    resolveSwarmPost?.({ status: 202, body: JSON.stringify({ swarm_run_id: "run-r", session_id: "s1", status: "queued" }) });
    await vi.waitFor(() => expect(channel).not.toBeNull());
    channel.onmessage({ type: "completed", payload: { status: "completed" } });
    await promise;
  });

  it("omits worker_reasoning entirely when every worker runs its profile default", async () => {
    const { launchSwarm } = await import("./swarm.js");
    const promise = launchSwarm("default thinking");
    await vi.waitFor(() => expect(state.swarm).not.toBeNull());
    const request = invokeMock.mock.calls.find(([cmd, opts]) => cmd === "gateway_request" && opts.path.endsWith("/swarm"));
    expect(JSON.parse(request[1].body).worker_reasoning).toBeUndefined();
    resolveSwarmPost?.({ status: 202, body: JSON.stringify({ swarm_run_id: "run-r2", session_id: "s1", status: "queued" }) });
    await vi.waitFor(() => expect(channel).not.toBeNull());
    channel.onmessage({ type: "completed", payload: { status: "completed" } });
    await promise;
  });
});

describe("swarm render coalescing (desktop-perf F-DP-14)", () => {
  // The contract under test is the paint COUNT per burst, not the beat's
  // latency: a scheduled beat can land later than any fixed sleep when the
  // suite is loaded, so observation polls within a bound while the strict
  // equality checks below hold the "exactly once" line. Settle windows span
  // ≥2 minimum-spacing beats so a per-event drip still lands inside them and
  // fails the equality.
  const SWARM_RENDER_MIN_MS = 32;
  const SETTLE_MS = SWARM_RENDER_MIN_MS * 2 + 50;
  const waitForPaints = async (paints, count, boundMs = 4000) => {
    const deadline = Date.now() + boundMs;
    while (paints.mock.calls.length < count && Date.now() < deadline) {
      await new Promise((resolve) => setTimeout(resolve, 25));
    }
    expect(paints.mock.calls.length).toBeGreaterThanOrEqual(count);
  };

  it("a burst of swarm events paints once, not once per event", async () => {
    const { setRenderCallback } = await import("../state/render-scheduling.js");
    const { handleSwarmEvent } = await import("./swarm.js");
    // Drain any pending beat left by an earlier test in this file — the
    // render latch is module state, and its beat must not land on the spy.
    // The drain outlasts the latch's scheduling horizon (one minimum-spacing
    // beat) by a wide margin before the spy is installed.
    setRenderCallback(() => {});
    await new Promise((resolve) => setTimeout(resolve, SWARM_RENDER_MIN_MS * 4));
    const paints = vi.fn();
    setRenderCallback(paints);
    state.swarm = { sessionId: "s1", status: "running", seq: 0 };
    try {
      // A hot activity burst — one wave event per child tool call. Before the
      // fold every event stacked its own rAF (its own full render).
      for (let i = 0; i < 7; i++) {
        handleSwarmEvent({ type: "progress", payload: {} });
      }
      // The burst never paints synchronously…
      expect(paints).not.toHaveBeenCalled();
      // …and coalesces to exactly one beat, whenever the beat lands.
      await waitForPaints(paints, 1);
      await new Promise((resolve) => setTimeout(resolve, SETTLE_MS));
      expect(paints).toHaveBeenCalledTimes(1);
      // A later event after the beat paints again (minimum spacing, not a
      // one-shot latch).
      handleSwarmEvent({ type: "progress", payload: {} });
      await waitForPaints(paints, 2);
      await new Promise((resolve) => setTimeout(resolve, SETTLE_MS));
      expect(paints).toHaveBeenCalledTimes(2);
    } finally {
      setRenderCallback(() => {});
    }
  });

  it("a backward clock step never defers the beat past one spacing horizon", async () => {
    // A restored test clock (or a real sleep/wake or NTP step) leaves
    // lastSwarmRenderAt in the future; the schedule must clamp the wait to
    // one minimum-spacing horizon instead of deferring the beat by the skew.
    const { setRenderCallback } = await import("../state/render-scheduling.js");
    const { handleSwarmEvent } = await import("./swarm.js");
    setRenderCallback(() => {});
    state.swarm = { sessionId: "s1", status: "running", seq: 0 };
    try {
      // Arm and fire a beat at fake-clock now ≈ 11 minutes ahead of real
      // time — the same skew the time-faking lease tests leave behind.
      vi.useFakeTimers();
      await vi.advanceTimersByTimeAsync(11 * 60 * 1000);
      handleSwarmEvent({ type: "progress", payload: {} });
      await vi.advanceTimersByTimeAsync(200);
      vi.useRealTimers();
      const paints = vi.fn();
      setRenderCallback(paints);
      handleSwarmEvent({ type: "progress", payload: {} });
      // One spacing horizon is 32ms; the bound only outlasts it.
      await waitForPaints(paints, 1, 1000);
    } finally {
      vi.useRealTimers();
      setRenderCallback(() => {});
    }
  });
});

describe("swarm callback ownership", () => {
  function accept(post, id) {
    post({ status: 202, body: JSON.stringify({ swarm_run_id: id }) });
  }

  it("settles out-of-order launches on their own channels", async () => {
    const { launchSwarm, swarmForSession } = await import("./swarm.js");
    const first = launchSwarm("first");
    const firstPost = resolveSwarmPost;
    state.selectedSessionId = "s2";
    const second = launchSwarm("second");
    accept(resolveSwarmPost, "b");
    await second;
    const secondChannel = channel;
    state.drafts.s2 = "next";
    accept(firstPost, "a");
    await first;
    channel.onmessage({ type: "progress", payload: progress() });
    channel.onmessage({ type: "completed", payload: { status: "failed" } });
    expect(swarmForSession("s2")).toMatchObject({ status: "running", waves: {} });
    expect(swarmForSession("s1")).toMatchObject({ status: "failed", swarmRunId: "a" });
    secondChannel.onmessage({ type: "completed", payload: { status: "completed" } });
    expect(swarmForSession("s2").status).toBe("completed");
    expect(state.drafts.s2).toBe("next");
  });

  it("ignores a retired channel after relaunch", async () => {
    const { launchSwarm, cancelSwarm } = await import("./swarm.js");
    const first = launchSwarm("first");
    accept(resolveSwarmPost, "old");
    await first;
    const retired = channel;
    emit({ type: "completed", payload: { status: "completed" } });
    const second = launchSwarm("second");
    accept(resolveSwarmPost, "current");
    await second;
    retired.onmessage({ type: "completed", payload: { status: "failed" } });
    expect(state.swarm.status).toBe("running");
    await cancelSwarm();
    expect(invokeMock).toHaveBeenCalledWith("gateway_request", expect.objectContaining({
      path: "/api/v1/sessions/s1/swarm/runs/current/cancel",
    }));
  });
});

it("does not finalize a replacement from an outstanding snapshot", async () => {
  const { armRunPoll } = await import("./swarm.js");
  vi.useFakeTimers();
  try {
    let reply;
    invokeMock.mockImplementation((cmd, opts) => {
      if (opts.path.endsWith("/runs/late")) return new Promise(resolve => { reply = resolve; });
      return Promise.resolve({ status: 200, body: "{}" });
    });
    state.swarm = { sessionId: "s1", swarmRunId: "late", status: "running", waves: {} };
    armRunPoll("s1", "late");
    await vi.advanceTimersByTimeAsync(3000);
    state.swarm = { sessionId: "s1", swarmRunId: "new", status: "running", waves: {} };
    reply({ status: 200, body: JSON.stringify({ status: "failed" }) });
    await vi.advanceTimersByTimeAsync(3000);
    expect(state.swarm.status).toBe("running");
  } finally {
    vi.useRealTimers();
  }
});

it("persists a background child's activity only to its own run", async () => {
  const { launchSwarm, clearSwarm } = await import("./swarm.js");
  vi.useFakeTimers();
  try {
    const pending = launchSwarm("first");
    resolveSwarmPost({ status: 202, body: JSON.stringify({ swarm_run_id: "background" }) });
    await pending;
    state.selectedSessionId = "s2";
    state.swarm = { sessionId: "s2", swarmRunId: "front", status: "running", waves: {} };
    emit({ type: "progress", payload: progress() });
    emit({ type: "activity", payload: {
      swarm: { wave_index: 1, child_index: 1 },
      activity: { type: "tool_started", tool_call_id: "t", tool_name: "read" },
    } });
    await vi.advanceTimersByTimeAsync(550);
    const writes = invokeMock.mock.calls.filter(([, opts]) => opts.method === "PATCH");
    expect(writes.map(([, opts]) => opts.path)).toEqual([
      "/api/v1/sessions/s1/swarm/runs/background/children/1/activity",
    ]);
    expect(state.swarm.waves).toEqual({});
  } finally {
    clearSwarm("s1");
    clearSwarm("s2");
    await vi.advanceTimersByTimeAsync(3000);
    vi.useRealTimers();
  }
});

it("keeps a late cancellation failure off the newly selected thread", async () => {
  const { cancelSwarm } = await import("./swarm.js");
  state.swarm = { sessionId: "s1", swarmRunId: "a", status: "running" };
  invokeMock.mockResolvedValueOnce({ status: 409, body: JSON.stringify({ error: "cannot cancel" }) });
  const pending = cancelSwarm();
  state.selectedSessionId = "s2";
  state.error = "second thread";
  await pending;
  expect(state.error).toBe("second thread");
});
