// Render tests for the delegation run view (state/run-view.js driving
// render/chat.js): while this thread's run has live delegated children, the
// chat pane shows the Run/Transcript tabs with the run view (waves grid +
// parent column keeping #transcript) as the body, the subagents strip stands
// down (the grid is the primary surface — no pill below the chat), and the
// transcript tab / a finished delegation restore the ordinary chat.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state, chat } from "../test/_harness.js";
import { renderChat } from "./chat.js";
import { applyChatSubagentEnvelope, setWorkerCardRenderCallback } from "../state/chat-subagents.js";
import { renderWorkerCards } from "./swarm.js";
import { swarmWindowBody } from "./swarm-window.js";
import { patch } from "./_internal.js";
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
  setWorkerCardRenderCallback(null);
  document.getElementById("floatWindowHost")?.remove();
  vi.useRealTimers();
});

function feedWorker(index, activity) {
  applyChatSubagentEnvelope("s1", {
    session_id: `0189c1d2-0000-7000-8000-00000000000${index}`,
    swarm: { ...ref, child_index: index }, activity,
  });
}

describe("worker stream paint budget", () => {
  it("folds eight interleaved workers without repainting the shell per token", () => {
    vi.useFakeTimers();
    for (let i = 1; i <= 8; i++) feedWorker(i, { type: "run_started" });
    renderChat();
    const stop = chat.querySelector('[data-action="stop-child"]');
    stop.focus();
    const cards = vi.fn(renderWorkerCards);
    setWorkerCardRenderCallback(cards);
    const full = vi.fn(renderChat);
    setRenderCallback(full);
    for (let frame = 0; frame < 10; frame++) {
      for (let i = 1; i <= 8; i++) {
        feedWorker(i, {
          type: i % 2 ? "reasoning_delta" : "content_delta",
          delta_only: true, delta: `${i}:${frame} `,
        });
      }
    }
    vi.advanceTimersByTime(100);
    expect(full).not.toHaveBeenCalled();
    expect(cards).toHaveBeenCalledTimes(1);
    const lines = chat.querySelectorAll(".swarm-child-now:not([hidden])");
    expect(lines).toHaveLength(8);
    lines.forEach((line, i) => expect(line.textContent).toContain(`${i + 1}:8 ${i + 1}:9`));
    expect(document.activeElement).toBe(stop);
  });

  it("advances a Grug worker's thought preview at the 30fps floor", () => {
    vi.useFakeTimers();
    startChild();
    const cards = vi.fn(renderWorkerCards);
    setWorkerCardRenderCallback(cards);
    feedWorker(1, { type: "reasoning_delta", delta_only: true, delta: "thinking" });
    vi.advanceTimersByTime(33);
    expect(cards).toHaveBeenCalledTimes(1);
  });

  it("keeps tool updates in both cards, with approvals and terminal changes immediate", () => {
    vi.useFakeTimers();
    startChild();
    const host = document.createElement("div");
    host.id = "floatWindowHost";
    document.body.append(host);
    const full = vi.fn(() => {
      renderChat();
      patch(host, swarmWindowBody());
    });
    full();
    const stop = chat.querySelector('[data-action="stop-child"]');
    stop.focus();
    setRenderCallback(full);
    setWorkerCardRenderCallback(renderWorkerCards);
    const tool = { tool_call_id: "call", tool_name: "read" };
    feedWorker(1, { type: "tool_started", ...tool });
    feedWorker(1, { type: "status", message: "checking" });
    vi.advanceTimersByTime(100);
    // Tool insertion must not replace the button between pointerdown and click.
    expect(document.activeElement).toBe(stop);
    expect(chat.querySelector('[data-action="stop-child"]')).toBe(stop);
    expect(full).toHaveBeenCalledTimes(1);
    for (const root of [chat, host]) {
      expect(root.querySelector(".swarm-child-now").textContent).toBe("read");
      expect(root.querySelector("[data-worker-tools]").childElementCount).toBeGreaterThan(0);
    }
    feedWorker(1, { type: "tool_completed", ...tool, success: true });
    feedWorker(1, { type: "content_delta", accumulated: "<done>" });
    vi.advanceTimersByTime(100);
    expect(full).toHaveBeenCalledTimes(1);
    for (const root of [chat, host]) {
      expect(root.querySelector(".swarm-child-now").textContent).toBe("<done>");
      expect(root.querySelector(".swarm-child-timeline")).not.toBeNull();
    }
    feedWorker(1, { type: "approval_requested", approval_id: "a", ...tool });
    expect(chat.querySelector('[data-action="resolve-child-approval"]')).not.toBeNull();
    feedWorker(1, { type: "approval_resolved", approval_id: "a" });
    expect(host.querySelector(".swarm-child-approval")).toBeNull();
    feedWorker(1, { type: "content_delta", accumulated: "late" });
    finishChild();
    expect(chat.querySelector(".run-view")).toBeNull();
    vi.advanceTimersByTime(100);
    expect(host.querySelector(".swarm-child-now")).toBeNull();
  });

  it("drops a queued paint on navigation but keeps the latest state for the return", () => {
    vi.useFakeTimers();
    startChild();
    const cards = vi.fn(renderWorkerCards);
    setWorkerCardRenderCallback(cards);
    feedWorker(1, { type: "content_delta", accumulated: "first" });
    state.selectedSessionId = "other";
    feedWorker(1, { type: "content_delta", delta_only: true, delta: " second" });
    vi.advanceTimersByTime(100);
    expect(cards).not.toHaveBeenCalled();
    state.selectedSessionId = "s1";
    renderChat();
    expect(chat.querySelector(".swarm-child-now").textContent).toBe("first second");
  });

  it("folds background traffic without painting the selected thread", () => {
    state.selectedSessionId = "other";
    const full = vi.fn();
    setRenderCallback(full);
    startChild();
    feedWorker(1, { type: "content_delta", accumulated: "working" });
    finishChild();
    expect(full).not.toHaveBeenCalled();
    expect(state.chatSubagents.s1.waves[1].children[0].phase).toBe("completed");
  });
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
