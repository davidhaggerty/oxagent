// Tests for the chat-run delegation surfaces (render/swarm.js +
// render/swarm-window.js): the compact strip renders one row per delegated
// child outside the swarm banner, and the SAME delegation window that carries
// a launched swarm's waves carries a chat run's `grug_agent` children — live
// from the run stream, or rebuilt from the durable child rows.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import {
  applyChatSubagentEnvelope,
  dismissChatSubagentsStrip,
  hydrateChatSubagents,
} from "../state/chat-subagents.js";
import { chatSubagentsStrip } from "./swarm.js";
import { swarmActivityWindow } from "./swarm-window.js";

const ref = {
  swarm_run_id: "chat-run",
  wave_index: 1,
  child_index: 1,
  worker_slot: 1,
  profile_id: "worker-a",
};

const childSession = "0189c1d2-0000-7000-8000-000000000001";

const openWindow = () => {
  state.floatWindows.swarm = { ...(state.floatWindows.swarm || {}), open: true };
};

beforeEach(() => {
  localStorage.clear();
  state.chatSubagents = {};
  state.swarm = null;
  state.selectedSessionId = "s1";
  if (state.floatWindows.swarm) state.floatWindows.swarm.open = false;
});

describe("chatSubagentsStrip", () => {
  it("renders empty without delegation", () => {
    expect(chatSubagentsStrip()).toBe("");
  });

  it("renders one row per child with a live stop button and done count", () => {
    applyChatSubagentEnvelope("s1", {
      sequence: 1,
      session_id: childSession, channel: "swarm-task",
      swarm: ref,
      activity: { type: "run_started" },
    });
    const html = chatSubagentsStrip();
    expect(html).toContain("Delegated workers");
    expect(html).toContain("0/1 done");
    expect(html).toContain("worker-a");
    // Live child with a UUID session: the per-child stop affordance.
    expect(html).toContain('data-action="stop-child"');
    // "Details" is the delegation window's own toggle (distinct from the
    // banner's "Show activity" so one locator never matches both) — the same
    // window either way.
    expect(html).toContain('data-action="toggle-delegation-window"');
  });

  it("surfaces the child's live thinking tail on the row's now-line", () => {
    applyChatSubagentEnvelope("s1", {
      sequence: 1,
      session_id: childSession, channel: "swarm-task",
      swarm: ref,
      activity: { type: "run_started" },
    });
    applyChatSubagentEnvelope("s1", {
      sequence: 2,
      session_id: childSession, channel: "swarm-task",
      swarm: ref,
      activity: { type: "reasoning_delta", accumulated: "  comparing  ember  hearth  palettes  " },
    });
    const html = chatSubagentsStrip();
    // Whitespace collapses and the line reads as thinking, not just "started".
    expect(html).toContain("thinking · comparing ember hearth palettes");
  });

  it("prefers the running tool over the thinking tail on the now-line", () => {
    applyChatSubagentEnvelope("s1", {
      sequence: 1,
      session_id: childSession, channel: "swarm-task",
      swarm: ref,
      activity: { type: "reasoning_delta", accumulated: "about to grep" },
    });
    applyChatSubagentEnvelope("s1", {
      sequence: 2,
      session_id: childSession, channel: "swarm-task",
      swarm: ref,
      activity: { type: "tool_started", tool_call_id: "t1", tool_name: "grep", summary: "search" },
    });
    const html = chatSubagentsStrip();
    expect(html).toContain('title="grep">grep</span>');
    expect(html).not.toContain("thinking · ");
  });

  it("completed children drop the stop button and count as done", () => {
    applyChatSubagentEnvelope("s1", {
      sequence: 1,
      session_id: childSession, channel: "swarm-task",
      swarm: ref,
      activity: { type: "run_started" },
    });
    applyChatSubagentEnvelope("s1", {
      sequence: 2,
      session_id: childSession, channel: "swarm-task",
      swarm: ref,
      activity: { type: "run_completed", status: "completed" },
    });
    const html = chatSubagentsStrip();
    expect(html).toContain("1/1 done");
    expect(html).not.toContain('data-action="stop-child"');
  });

  it("folds finished children into one chip per specialist and phase", () => {
    const spawn = (index, profile, status) => {
      const session = `0189c1d2-0000-7000-8000-00000000000${index}`;
      const swarm = { ...ref, child_index: index, worker_slot: index, profile_id: profile };
      applyChatSubagentEnvelope("s1", {
        sequence: 1,
        session_id: session, channel: "swarm-task", swarm,
        activity: { type: "run_started" },
      });
      applyChatSubagentEnvelope("s1", {
        sequence: 2,
        session_id: session, channel: "swarm-task", swarm,
        activity: { type: "run_completed", status },
      });
    };
    spawn(1, "researcher", "completed");
    spawn(2, "researcher", "completed");
    spawn(3, "researcher", "completed");
    spawn(4, "builder", "completed");
    spawn(5, "builder", "completed");
    spawn(6, "builder", "cancelled");
    const html = chatSubagentsStrip();
    // No per-child rows once every child is settled — one chip per group.
    expect(html).not.toContain("chat-subagents-row");
    expect(html.match(/chat-subagents-chip swarm-child--/g)).toHaveLength(3);
    expect(html).toContain("5/6 done");
    expect(html).toContain("×3");
    expect(html).toContain("×2");
    expect(html).toContain("Stopped");
  });

  it("keeps a live child on its own row while finished ones fold into chips", () => {
    applyChatSubagentEnvelope("s1", {
      sequence: 1,
      session_id: childSession, channel: "swarm-task",
      swarm: ref,
      activity: { type: "run_started" },
    });
    hydrateChatSubagents("s1", [
      { session_id: childSession, channel: "swarm-task", specialist: "worker-a", status: "started" },
      {
        session_id: "0189c1d2-0000-7000-8000-000000000009",
        channel: "swarm-task", specialist: "done-worker", status: "completed",
      },
    ]);
    const html = chatSubagentsStrip();
    expect(html).toContain("chat-subagents-row swarm-child--started");
    expect(html).not.toContain("chat-subagents-row swarm-child--completed");
    expect(html).toContain("chat-subagents-chip swarm-child--completed");
    expect(html).toContain('data-action="stop-child"');
  });
});

describe("delegation window — chat-run children", () => {
  it("renders the child-card grid from the live mirror when open", () => {
    applyChatSubagentEnvelope("s1", {
      sequence: 1,
      session_id: childSession, channel: "swarm-task",
      swarm: ref,
      activity: { type: "run_started" },
    });
    // Closed by default — the chrome helper owns the open check.
    expect(swarmActivityWindow()).toBe("");

    openWindow();
    const html = swarmActivityWindow();
    expect(html).toContain("Delegations");
    expect(html).toContain("swarm-child");
    expect(html).toContain("worker-a");
  });

  it("names the thread, not a missing swarm run, when there is nothing to show", () => {
    openWindow();
    expect(swarmActivityWindow()).toContain("No delegated workers for this thread");
  });
});

describe("delegation roster rebuilt from the durable child rows", () => {
  it("hydrates a chat-run roster when no live mirror exists", () => {
    const built = hydrateChatSubagents("s1", [
      {
        session_id: childSession, channel: "swarm-task",
        title: "swarm child: Bolt · grug",
        specialist: "grug",
        task_preview: "draft the opening checklist",
        status: "completed",
        access: "workspace_write",
        wave_index: 1,
      },
    ]);
    expect(built).toBe(true);
    expect(state.chatSubagents.s1.waves["1"].children[0].recorded).toBe(true);
    // The strip reads the rebuilt roster like any other.
    const strip = chatSubagentsStrip();
    expect(strip).toContain("1/1 done");
    expect(strip).toContain("grug");
    // …and the window names where it came from.
    openWindow();
    const windowHtml = swarmActivityWindow();
    expect(windowHtml).toContain("Delegated workers");
    expect(windowHtml).toContain("draft the opening checklist");
    expect(windowHtml).toContain("grug");
  });

  it("never claims a live run for a row with no terminal status", () => {
    hydrateChatSubagents("s1", [
      {
        session_id: childSession, channel: "swarm-task",
        specialist: "grug",
        task_preview: "review the trail page",
        status: null,
        wave_index: 1,
      },
    ]);
    const strip = chatSubagentsStrip();
    // Not evidence of activity: no spinner claim, no Stop, not counted done.
    expect(strip).toContain("No status");
    expect(strip).toContain("0/1 done");
    expect(strip).not.toContain('data-action="stop-child"');
    openWindow();
    expect(swarmActivityWindow()).not.toContain('data-action="stop-child"');
    expect(swarmActivityWindow()).not.toContain("spinner");
  });

  it("merges task records without overwriting a live card and excludes Consults", () => {
    applyChatSubagentEnvelope("s1", { session_id: childSession, swarm: ref, activity: { type: "run_started" } });
    hydrateChatSubagents("s1", [
      { session_id: childSession, channel: "swarm-task", task_preview: "investigate", status: "started" },
      { session_id: "consult", channel: "consult", task_preview: "not a worker" },
    ]);
    const cards = state.chatSubagents.s1.waves["1"].children;
    expect(cards).toHaveLength(1);
    expect(cards[0]).toMatchObject({ taskPreview: "investigate", phase: "started" });
  });

  it("settles a live card from a terminal record when the envelope was missed", () => {
    // The parent turn ended before this child did, so its `run_completed`
    // envelope went to a closed chat stream. The record is the only witness.
    applyChatSubagentEnvelope("s1", {
      sequence: 1,
      session_id: childSession,
      swarm: ref,
      activity: { type: "run_started" },
    });
    applyChatSubagentEnvelope("s1", {
      sequence: 2,
      session_id: childSession,
      swarm: ref,
      activity: { type: "tool_started", tool_call_id: "t1", tool_name: "read", summary: "read a file" },
    });
    expect(chatSubagentsStrip()).toContain('data-action="stop-child"');

    hydrateChatSubagents("s1", [
      { session_id: childSession, channel: "swarm-task", task_preview: "investigate", status: "completed" },
    ]);

    const card = state.chatSubagents.s1.waves["1"].children[0];
    expect(card.phase).toBe("completed");
    expect(card.activeTool).toBeNull();
    expect(chatSubagentsStrip()).toContain("1/1 done");
    expect(chatSubagentsStrip()).not.toContain('data-action="stop-child"');
  });

  it("never downgrades a settled card from a live-looking record", () => {
    applyChatSubagentEnvelope("s1", {
      sequence: 1,
      session_id: childSession,
      swarm: ref,
      activity: { type: "run_completed", status: "completed" },
    });
    hydrateChatSubagents("s1", [
      { session_id: childSession, channel: "swarm-task", status: "started" },
    ]);
    expect(state.chatSubagents.s1.waves["1"].children[0].phase).toBe("completed");
  });

  it("dismiss hides the strip but keeps the roster and the window", () => {
    hydrateChatSubagents("s1", [
      { session_id: childSession, channel: "swarm-task", specialist: "grug", task_preview: "draft it", status: "completed", wave_index: 1 },
    ]);
    dismissChatSubagentsStrip("s1");
    expect(chatSubagentsStrip()).toBe("");
    // The roster (and so the window) survives the dismissal.
    openWindow();
    expect(swarmActivityWindow()).toContain("swarm-child");
  });

  it("a NEW child brings a dismissed strip back", () => {
    hydrateChatSubagents("s1", [
      { session_id: childSession, channel: "swarm-task", specialist: "grug", task_preview: "draft it", status: "completed", wave_index: 1 },
    ]);
    dismissChatSubagentsStrip("s1");
    applyChatSubagentEnvelope("s1", {
      sequence: 1,
      session_id: "0189c1d2-0000-7000-8000-000000000002",
      swarm: { ...ref, child_index: 2, worker_slot: 2 },
      activity: { type: "run_started" },
    });
    expect(chatSubagentsStrip()).toContain("Delegated workers");
  });
});
