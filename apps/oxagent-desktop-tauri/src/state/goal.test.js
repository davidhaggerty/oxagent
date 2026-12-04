// Tests for the goal SSE reducer (state/goal.js): the live half of the
// ◎ Goal chip. Exported so tests can drive the reducer directly without a
// live Tauri channel (the swarm.test.js pattern).
//
// What we verify:
//   - progress folds iteration/tokens/budget/next_action into state.goal
//   - status_changed moves the status and records the reason
//   - completed flips the chip green and is reflected immediately
//   - events for another session are ignored (session scoping)
//   - an absent goal row ignores everything (no crash on null)

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock } from "../test/_harness.js";
import {
  handleGoalEvent,
  isLiveGoalStatus,
  setGoalPendingAction,
  subscribeGoalEvents,
} from "./goal.js";

beforeEach(() => {
  state.selectedSessionId = "s1";
  state.goal = {
    sessionId: "s1",
    objective: "impl goal mode",
    status: "active",
    token_budget: 50_000,
    tokens_used: 0,
    iteration: 0,
    latest_verification: null,
  };
});

function payload(overrides = {}) {
  return {
    session_id: "s1",
    status: "active",
    iteration: 1,
    tokens_used: 500,
    token_budget: 50_000,
    ...overrides,
  };
}

describe("goal event reducer", () => {
  it("progress folds usage + iteration into the row", () => {
    handleGoalEvent({ type: "progress", payload: payload({ iteration: 3, tokens_used: 12_400 }) }, "s1");
    expect(state.goal.iteration).toBe(3);
    expect(state.goal.tokens_used).toBe(12_400);
    expect(state.goal.status).toBe("active");
  });

  it("status_changed moves the status and keeps the reason", () => {
    handleGoalEvent(
      { type: "status_changed", payload: payload({ status: "paused", reason: "operator paused" }) },
      "s1",
    );
    expect(state.goal.status).toBe("paused");
    expect(state.goal.reason).toBe("operator paused");
  });

  it("completed flips the status to complete", () => {
    handleGoalEvent(
      { type: "completed", payload: payload({ status: "complete", reason: "all requirements verified" }) },
      "s1",
    );
    expect(state.goal.status).toBe("complete");
    expect(state.goal.reason).toBe("all requirements verified");
  });

  it("ignores events for another session", () => {
    handleGoalEvent({ type: "status_changed", payload: payload({ status: "paused" }) }, "other");
    expect(state.goal.status).toBe("active");
  });

  it("tolerates a missing goal row", () => {
    state.goal = null;
    expect(() =>
      handleGoalEvent({ type: "progress", payload: payload() }, "s1"),
    ).not.toThrow();
  });

  it("an error frame leaves the last known state alone", () => {
    handleGoalEvent({ type: "error", payload: { message: "stream dropped" } }, "s1");
    expect(state.goal.status).toBe("active");
    expect(state.goal.iteration).toBe(0);
  });

  // The stream is live for every non-terminal status: a parked goal still
  // re-parks, re-verifies, and resumes, and gating on `active` is why a
  // resumed goal's card could never show what happened next.
  it("keeps the stream live for parked and budget-limited goals", () => {
    expect(isLiveGoalStatus("active")).toBe(true);
    expect(isLiveGoalStatus("paused")).toBe(true);
    expect(isLiveGoalStatus("budget_limited")).toBe(true);
    expect(isLiveGoalStatus("complete")).toBe(false);
    expect(isLiveGoalStatus(undefined)).toBe(false);
  });

  it("a status_changed re-park after a resume becomes a card note", () => {
    state.goal.resumeRequested = true;
    handleGoalEvent(
      { type: "status_changed", payload: payload({ status: "paused", reason: "completion verifier unavailable (3 consecutive failures)" }) },
      "s1",
    );
    expect(state.goal.status).toBe("paused");
    expect(state.goal.note).toBe(
      "parked again: completion verifier unavailable (3 consecutive failures)",
    );
    expect(state.goal.resumeRequested).toBe(false);
  });

  it("a plain pause (no resume requested) leaves no re-park note", () => {
    handleGoalEvent(
      { type: "status_changed", payload: payload({ status: "paused", reason: "operator paused" }) },
      "s1",
    );
    expect(state.goal.note).toBeUndefined();
  });

  it("a blocked frame records the guard and clears on completion", () => {
    handleGoalEvent({ type: "blocked", payload: payload({ blocked_by: "active_run" }) }, "s1");
    expect(state.goal.blocked_by).toBe("active_run");
    handleGoalEvent({ type: "completed", payload: payload({ status: "complete" }) }, "s1");
    expect(state.goal.status).toBe("complete");
    expect(state.goal.blocked_by).toBe(null);
  });

  it("a status event clears the in-flight action marker", async () => {
    const { goalPendingAction } = await import("./goal.js");
    setGoalPendingAction("goal-resume");
    expect(goalPendingAction()).toBe("goal-resume");
    handleGoalEvent({ type: "progress", payload: payload() }, "s1");
    expect(goalPendingAction()).toBe(null);
  });
});

// ── F-DP-24: the goal SSE subscribe latch (perf-refactor PC-2) ──

describe("goal SSE subscription latch (F-DP-24)", () => {
  beforeEach(() => {
    invokeMock.mockReset();
  });

  it("opens one socket per session while connected — repeat subscribes are no-ops", () => {
    // The pre-fix shape: loadSession called subscribeGoalEvents every 3s
    // during a goal run; each call opened a new socket, the shell's
    // same-key replace cancelled the live one, and the cancelled drain
    // re-armed — ~1 open/cancel per second with forking timer chains.
    invokeMock.mockReturnValue(new Promise(() => {}));
    subscribeGoalEvents("goal-latch-a");
    subscribeGoalEvents("goal-latch-a");
    subscribeGoalEvents("goal-latch-a");
    expect(invokeMock).toHaveBeenCalledTimes(1);
  });

  it("releases the latch when the stream ends so a live goal can re-arm", async () => {
    let resolveStream;
    invokeMock.mockImplementation(
      () => new Promise((resolve) => { resolveStream = resolve; }),
    );
    subscribeGoalEvents("goal-latch-b");
    expect(invokeMock).toHaveBeenCalledTimes(1);
    resolveStream();
    // The .then() releases the latch before scheduling its backoff re-arm;
    // a direct call once the drain settled must be able to subscribe again.
    await vi.waitFor(() => {
      subscribeGoalEvents("goal-latch-b");
      expect(invokeMock).toHaveBeenCalledTimes(2);
    });
  });
});
