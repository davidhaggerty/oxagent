// The dispatch-session rail clamp. A BACKGROUND
// session's wide stream frames — oxloop nudge/gate frames, terminals — used to
// schedule full-app paints: 24 full-scope schedules (8 landed) in one measured
// churn window with four parallel runs, every one of them repainting nine
// panes for state that only that session's own transcript and its rail row
// display. The clamp routes those to a rail slot beside the viewed ladder;
// the viewed thread's paints are untouched.
//
// Live attribution (probe, churn-only, stacks captured): 15 full renders in
// the window = 8 paintStream flushes (bg nudge/terminal frames) + 5 recency
// ticks (fixed separately, main.js paints the sidebar rung now) + 2
// select-session re-entries.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock } from "./_harness.js";
import { streamSend } from "../state/streaming.js";
import { setRenderCallback, setSidebarRenderCallback, setChatRenderCallback, setTranscriptRenderCallback } from "../state/render-scheduling.js";

let channel = null;
let resolveInvoke = null;
let fullRenders = null;
let railRenders = null;
let chatRenders = null;
let transcriptRenders = null;

const tick = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const nudgeFrame = (sequence) => ({
  type: "activity",
  payload: {
    sequence,
    // A raw oxloop gate frame: no `activity` variant, so the fold routes to
    // the nudge ledger — the measured 24×-per-window scheduler.
    name: "oxloop.thrash.nudge",
    iteration: 3,
    message: "change approach",
    payload: { mode: "advisory" },
  },
});

beforeEach(() => {
  vi.clearAllMocks();
  invokeMock.mockImplementation((cmd, opts) => {
    if (cmd === "stream_agent_activity") {
      channel = opts?.onEvent;
      return new Promise((resolve) => { resolveInvoke = resolve; });
    }
    if (cmd === "gateway_request") {
      if (opts?.path === "/api/v1/sessions") {
        return Promise.resolve({ status: 200, body: JSON.stringify({ sessions: [
          { session_id: "s1", title: "Viewed", updated_at: "2026-10-06T00:00:00Z", active: false },
          { session_id: "bg", title: "Bg", updated_at: "2026-10-06T00:00:05Z", active: true },
        ] }) });
      }
      return Promise.resolve({ status: 200, body: "{}" });
    }
    return Promise.resolve("{}");
  });
  fullRenders = vi.fn();
  railRenders = vi.fn();
  chatRenders = vi.fn();
  transcriptRenders = vi.fn();
  setRenderCallback(fullRenders);
  setSidebarRenderCallback(railRenders);
  setChatRenderCallback(chatRenders);
  setTranscriptRenderCallback(transcriptRenders);
  state.streaming = null;
  state.streams = {};
  state.sendingSessions = [];
  state.selectedSessionId = "s1";
  state.sessions = [
    { session_id: "s1", title: "Viewed", updated_at: "2026-10-06T00:00:00Z", active: false },
    { session_id: "bg", title: "Bg", updated_at: "2026-10-06T00:00:05Z", active: true },
  ];
  state.history = [];
  state.drafts = {};
  state.attachments = [];
  state.messageQueue = {};
  state.editingMessageIndex = null;
  state.error = null;
  state.lastRun = null;
  state.oxloop = null;
  state.fleet = { selected_agent_id: null };
  state.floatWindows = {};
});

describe("dispatch-session rail clamp — background frames paint the rail, viewed frames keep the ladder", () => {
  it("a background nudge frame takes the rail slot: zero full/chat/transcript paints", async () => {
    const sendDone = streamSend("go", [], { sessionId: "bg" });
    await tick(300); // outlive the send's own throttled start-up paint
    expect(state.streams.bg).toBeTruthy();
    fullRenders.mockClear();
    railRenders.mockClear();
    chatRenders.mockClear();
    transcriptRenders.mockClear();

    channel.onmessage(nudgeFrame(1));
    await tick(200); // one throttle window + a frame

    expect(fullRenders).not.toHaveBeenCalled();
    expect(chatRenders).not.toHaveBeenCalled();
    expect(transcriptRenders).not.toHaveBeenCalled();
    expect(railRenders).toHaveBeenCalled();
    resolveInvoke();
    await sendDone;
  });

  it("a burst of background nudges coalesces into ONE rail paint", async () => {
    const sendDone = streamSend("go", [], { sessionId: "bg" });
    await tick(300);
    fullRenders.mockClear();
    railRenders.mockClear();
    chatRenders.mockClear();
    transcriptRenders.mockClear();

    channel.onmessage(nudgeFrame(1));
    channel.onmessage(nudgeFrame(2));
    channel.onmessage(nudgeFrame(3));
    await tick(200);

    expect(railRenders).toHaveBeenCalledTimes(1);
    expect(fullRenders).not.toHaveBeenCalled();
    resolveInvoke();
    await sendDone;
  });

  it("the same nudge frame on the VIEWED thread still takes its full render", async () => {
    const sendDone = streamSend("go");
    await tick(300);
    expect(state.streaming).toBeTruthy();
    fullRenders.mockClear();
    railRenders.mockClear();

    channel.onmessage(nudgeFrame(1));
    await tick(200);

    expect(fullRenders).toHaveBeenCalled();
    resolveInvoke();
    await sendDone;
  });

  it("a viewed text delta is never swallowed by the clamp", async () => {
    const sendDone = streamSend("go");
    await tick(300);
    transcriptRenders.mockClear();

    channel.onmessage({
      type: "activity",
      payload: { sequence: 2, activity: { type: "content_delta", accumulated: "Hello" } },
    });
    await tick(200);

    expect(transcriptRenders).toHaveBeenCalled();
    resolveInvoke();
    await sendDone;
  });
});
