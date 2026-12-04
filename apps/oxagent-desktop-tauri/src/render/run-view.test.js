// Render tests for the delegation run view (state/run-view.js driving
// render/chat.js): while this thread's run has live delegated children, the
// chat pane shows the Run/Transcript tabs with the run view (waves grid +
// parent column keeping #transcript) as the body, the subagents strip stands
// down (the grid is the primary surface — no pill below the chat), and the
// transcript tab / a finished delegation restore the ordinary chat.

import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { state, chat } from "../test/_harness.js";
import { renderChat } from "./chat.js";
import { applyChatSubagentEnvelope } from "../state/chat-subagents.js";
import { setRunViewTab, resetRunViewForTest } from "../state/run-view.js";
import { setRenderCallback } from "../state/render-scheduling.js";

const ref = {
  swarm_run_id: "chat-run",
  wave_index: 1,
  child_index: 1,
  worker_slot: 1,
  profile_id: "worker-a",
};

function startChild() {
  applyChatSubagentEnvelope("s1", {
    sequence: 1,
    session_id: "0189c1d2-0000-7000-8000-000000000001",
    swarm: ref,
    activity: { type: "run_started" },
  });
}

function finishChild() {
  applyChatSubagentEnvelope("s1", {
    sequence: 2,
    session_id: "0189c1d2-0000-7000-8000-000000000001",
    swarm: ref,
    activity: { type: "run_completed", status: "completed" },
  });
}

beforeEach(() => {
  localStorage.clear();
  state.chatSubagents = {};
  state.swarm = null;
  state.selectedSessionId = "s1";
  state.sessions = [{ session_id: "s1", title: "T" }];
  state.providerConfig = { providers: [] };
  state.info = { model: "gpt-4o" };
  state.streaming = null;
  state.history = [];
  state.attachments = [];
  state.drafts = {};
  state.messageQueue = {};
  state.error = null;
  state.lastRun = null;
  state.router = null;
  state.oxloop = null;
  state.todos = [];
  state.objective = null;
  state.fleet = { selected_agent_id: null };
  state.uiLevel = "advanced";
  resetRunViewForTest();
});

afterEach(() => {
  setRenderCallback(null);
});

describe("delegation run view rendering", () => {
  it("shows the run view with tabs while children are live", () => {
    startChild();
    renderChat();
    expect(chat.innerHTML).toContain("run-view-tabs");
    expect(chat.innerHTML).toContain('data-action="set-run-view-tab"');
    expect(chat.querySelector(".run-view")).not.toBeNull();
    expect(chat.querySelector(".run-view .swarm-waves")).not.toBeNull();
    // The parent column keeps the transcript paint target.
    expect(chat.querySelector(".run-view-parent #transcript")).not.toBeNull();
  });

  it("stands the subagents strip down while tabs are up (no pill below the chat)", () => {
    startChild();
    renderChat();
    expect(chat.querySelector(".chat-subagents")).toBeNull();

    // Transcript tab: the ordinary chat body returns, the strip stays down
    // (the tab strip is the switcher now).
    setRunViewTab("s1", "transcript");
    renderChat();
    expect(chat.querySelector("#transcript.transcript-chat")).not.toBeNull();
    expect(chat.querySelector(".run-view")).toBeNull();
    expect(chat.innerHTML).toContain("run-view-tabs");
    expect(chat.querySelector(".chat-subagents")).toBeNull();
  });

  it("retires the tabs and restores the ordinary chat once children finish", () => {
    startChild();
    finishChild();
    renderChat();
    expect(chat.innerHTML).not.toContain("run-view-tabs");
    expect(chat.querySelector("#transcript.transcript-chat")).not.toBeNull();
    expect(chat.querySelector(".run-view")).toBeNull();
  });
});
