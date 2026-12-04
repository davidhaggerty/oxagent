// Tests for the run-view state (state/run-view.js): while a chat run has live
// delegated children the run view is the default primary pane, the operator's
// Transcript choice is sticky for that delegation instance, a fresh delegation
// re-defaults to the run view, and a finished delegation (every child
// terminal) retires the tabs entirely.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import { applyChatSubagentEnvelope, clearChatSubagents } from "./chat-subagents.js";
import { delegationMirrorLive, runViewActive, setRunViewTab, resetRunViewForTest } from "./run-view.js";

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
  state.selectedSessionId = "s1";
  resetRunViewForTest();
});

describe("run-view state", () => {
  it("is inactive without a delegation mirror", () => {
    expect(delegationMirrorLive("s1")).toBeNull();
    expect(runViewActive("s1")).toBe(false);
  });

  it("defaults to the run view while any child is live", () => {
    applyChatSubagentEnvelope("s1", envelope({ type: "run_started" }));
    expect(delegationMirrorLive("s1")).not.toBeNull();
    expect(runViewActive("s1")).toBe(true);

    // One child terminal, one still live: the run view stays.
    applyChatSubagentEnvelope("s1", envelope({ type: "run_completed", status: "completed" }));
    const second = applySecondChild("running");
    expect(second).toBe(true);
    expect(runViewActive("s1")).toBe(true);
  });

  it("keeps the operator's transcript choice for the current delegation", () => {
    applyChatSubagentEnvelope("s1", envelope({ type: "run_started" }));
    setRunViewTab("s1", "transcript");
    expect(runViewActive("s1")).toBe(false);
    setRunViewTab("s1", "run");
    expect(runViewActive("s1")).toBe(true);
  });

  it("ignores unknown tab values", () => {
    applyChatSubagentEnvelope("s1", envelope({ type: "run_started" }));
    setRunViewTab("s1", "banana");
    expect(runViewActive("s1")).toBe(true);
  });

  it("re-defaults to the run view for a fresh delegation", () => {
    applyChatSubagentEnvelope("s1", envelope({ type: "run_started" }));
    setRunViewTab("s1", "transcript");
    expect(runViewActive("s1")).toBe(false);

    // The mirror clears (run ended, strip dismissed) and a NEW delegation
    // starts: a fresh epoch, the choice does not carry over.
    clearChatSubagents("s1");
    applyChatSubagentEnvelope("s1", envelope({ type: "run_started" }));
    expect(runViewActive("s1")).toBe(true);
  });

  it("retires once every child reached a terminal phase", () => {
    applyChatSubagentEnvelope("s1", envelope({ type: "run_started" }));
    applyChatSubagentEnvelope("s1", envelope({ type: "run_completed", status: "completed" }));
    expect(delegationMirrorLive("s1")).toBeNull();
    expect(runViewActive("s1")).toBe(false);
  });
});

/// Add a second live child; returns whether it is live.
function applySecondChild(phase) {
  const secondRef = { ...ref, child_index: 2, worker_slot: 2, profile_id: "worker-b" };
  applyChatSubagentEnvelope("s1", {
    sequence: 2,
    session_id: "child-2",
    swarm: secondRef,
    activity: phase === "running"
      ? { type: "run_started" }
      : { type: "run_completed", status: "completed" },
  });
  const children = Object.values(state.chatSubagents.s1.waves).flatMap((w) => w.children);
  const second = children.find((c) => c.childIndex === 2);
  return second.phase === "started";
}
