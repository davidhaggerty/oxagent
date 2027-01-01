// Replay-burst coalescing (F-DP-7): opening a thread with a live run
// re-attaches the run's activity stream with `since_seq=0`, so the gateway
// replays the run's recent frames back-to-back. Those frames are DISCRETE
// events — status flips, approval cards, tool rows, todos updates, the
// terminal — each asking for a full-scope paint, and a forced frame used to
// pre-empt the stream throttle entirely (render immediately, cancel whatever
// was pending). One click therefore re-diffed all nine panes once per frame:
// measured on the desktop-perf fixture, opening a thread with a live run cost
// ~58 full-only paints against 1 for a cold thread open.
//
// The contract now: a forced frame UPGRADES the pending paint to `full` but
// never pre-empts the throttle window, so a burst collapses into one paint per
// window while an isolated frame still lands on the next frame.
//
// The driver is `todos_updated` with the Progress HUD OPEN — a repeatable,
// non-terminal frame that escalates to a full-scope schedule on every arrival
// (a body-level float window is invisible to a chat-scoped paint). Drives the
// real streamSend channel path with the harness invoke mock, exactly as
// streaming-render-scope.test.js does.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state, invokeMock } from "./_harness.js";
import { streamSend } from "../state/streaming.js";
import { setRenderCallback, setTranscriptRenderCallback, setChatRenderCallback } from "../state/render-scheduling.js";

let channel = null;
let resolveInvoke = null;
let fullRenders = null;
let scopedRenders = null;
let chatRenders = null;

const tick = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const emitTodos = (sequence) =>
  channel.onmessage({
    type: "activity",
    payload: { sequence, activity: { type: "todos_updated", todos: [{ id: `t${sequence}`, text: "step", done: false }] } },
  });

const emitDelta = (text, sequence) =>
  channel.onmessage({ type: "activity", payload: { sequence, activity: { type: "content_delta", accumulated: text } } });

beforeEach(() => {
  vi.clearAllMocks();
  invokeMock.mockImplementation((cmd, opts) => {
    if (cmd === "stream_agent_activity") {
      channel = opts?.onEvent;
      return new Promise((resolve) => { resolveInvoke = resolve; });
    }
    // gateway_request etc. — empty JSON keeps loadSession happy.
    return Promise.resolve("{}");
  });
  fullRenders = vi.fn();
  scopedRenders = vi.fn();
  chatRenders = vi.fn();
  setRenderCallback(fullRenders);
  setTranscriptRenderCallback(scopedRenders);
  // Wired exactly like main.js: without the chat rung every chat-scoped paint
  // degrades to a full render and the counts below assert the wrong shape.
  setChatRenderCallback(chatRenders);
  state.streaming = null;
  state.sendingSessionId = null;
  state.lastUserMessageBySession = {};
  state.selectedSessionId = "s1";
  state.error = null;
  state.sessions = [{ session_id: "s1", title: "Test", message_count: 0 }];
  state.history = [];
  state.drafts = {};
  state.attachments = [];
  state.messageQueue = {};
  state.editingMessageIndex = null;
  state.fleet = { selected_agent_id: null };
  // The Progress HUD open is what turns each todos update into a forced full
  // render — an operator watching a long run has exactly this shape.
  state.floatWindows = { ...(state.floatWindows || {}), progress: { open: true } };
  channel = null;
  resolveInvoke = null;
});

afterEach(async () => {
  // Drain late timers into THIS test's torn-down callbacks, so a leaked timer
  // can't fire a render into the next test's fresh mocks.
  await tick(300);
  setRenderCallback(null);
  setTranscriptRenderCallback(null);
  setChatRenderCallback(null);
});

describe("replay burst — forced frames share the throttle window", () => {
  it("collapses a replay burst into one paint per window", async () => {
    const send = streamSend("hi");
    await tick(0);
    // The send's own optimistic frame is a forced full render; measure past it.
    const baseline = fullRenders.mock.calls.length;
    try {
      // Six forced frames inside a couple of throttle windows: the replay
      // burst's own cadence. Before coalescing this cost six full renders,
      // one per frame. The bound is one paint PER WINDOW, not one per burst —
      // the send's own paints land inside the same windows and may share
      // them; with the 30fps floor (32 ms) a 60 ms burst spans ~2 windows.
      for (let i = 0; i < 6; i += 1) {
        emitTodos(i + 1);
        await tick(10);
      }
      await tick(250);
      expect(fullRenders.mock.calls.length - baseline).toBeLessThanOrEqual(4);
    } finally {
      if (resolveInvoke) resolveInvoke();
      await send;
    }
  });

  it("still lands an isolated forced frame on the next window", async () => {
    const send = streamSend("hi");
    await tick(0);
    const baseline = fullRenders.mock.calls.length;
    try {
      emitTodos(1);
      await tick(250);
      // Not dropped: the throttle is a minimum SPACING, so one frame still
      // costs one paint.
      expect(fullRenders.mock.calls.length - baseline).toBe(1);
    } finally {
      if (resolveInvoke) resolveInvoke();
      await send;
    }
  });

  it("upgrades a pending text delta to the full scope rather than dropping it", async () => {
    const send = streamSend("hi");
    await tick(0);
    const fullBaseline = fullRenders.mock.calls.length;
    const scopedBaseline = scopedRenders.mock.calls.length;
    try {
      emitDelta("hello", 1);
      emitTodos(2); // widens the pending transcript paint
      await tick(250);
      expect(fullRenders.mock.calls.length - fullBaseline).toBe(1);
      expect(scopedRenders.mock.calls.length - scopedBaseline).toBe(0);
    } finally {
      if (resolveInvoke) resolveInvoke();
      await send;
    }
  });

  it("keeps a long delta burst at the throttle rate, not the frame rate", async () => {
    const send = streamSend("hi");
    await tick(0);
    const scopedBaseline = scopedRenders.mock.calls.length;
    try {
      // 300 deltas over ~3 s: the frame count must track the throttle window
      // (~30/s at the 30fps floor), never the arrival count. A paint-count win
      // alone cannot see a throttle regression — this can.
      for (let i = 0; i < 300; i += 1) {
        emitDelta("x", i + 1);
        await tick(10);
      }
      await tick(250);
      const painted = scopedRenders.mock.calls.length - scopedBaseline;
      expect(painted).toBeGreaterThan(1);
      // Transcript-scoped text deltas ride DELTA_RENDER_MIN_MS (32ms, 30fps —
      // the visible-tail contract), so the ceiling is the burst window at that
      // floor plus margin, never the arrival count.
      expect(painted).toBeLessThanOrEqual(150);
    } finally {
      if (resolveInvoke) resolveInvoke();
      await send;
    }
  });
});