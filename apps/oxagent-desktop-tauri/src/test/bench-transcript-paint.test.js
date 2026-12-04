// Live paints for a watched benchmark cell.
//
// A cell streams into `state.streams[<cell session>]` — never `state.streaming`
// — so every paint the streaming scheduler makes used to treat it as a
// background session: deltas were dropped outright (F-DP-27's "no live surface"
// rule) and wide frames were clamped to the rail. While the Bench pane watches
// that cell, though, the pane IS its live surface. These pins cover the
// routing: deltas paint the bench section through its scoped callback, wide
// frames ride the normal ladder (renderChat routes them to the pane by view
// mode), an unrelated background session still paints nothing, and a watched
// cell's catch-up replay holds paints exactly like a viewed thread's.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state, invokeMock } from "./_harness.js";
import { handleStreamEvent, freshStreamingState } from "../state/streaming.js";
import {
  setRenderCallback,
  setTranscriptRenderCallback,
  setBenchTranscriptRenderCallback,
  setChatRenderCallback,
} from "../state/render-scheduling.js";

const CELL = "benchmark-task:run-1:0:0";
const BACKGROUND = "benchmark-task:run-1:0:1";
// Longer than every throttle window + happy-dom's rAF cadence.
const PAINT_MS = 250;
const tick = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

let fullRenders;
let transcriptRenders;
let benchRenders;
let chatRenders;

const delta = (i, extra = {}) => ({
  type: "activity",
  payload: { sequence: 10 + i, activity: { type: "content_delta", accumulated: `live ${i}`, ...extra } },
});
const replayedDelta = (i) => ({
  type: "activity",
  payload: { replayed: true, sequence: i, activity: { type: "content_delta", accumulated: `replay ${i}` } },
});

function watchCell(id = CELL) {
  state.centerTab = "benchmarks";
  state.viewMode = "benchmark-cell";
  state.benchTranscript = { sessionId: id, title: "pagoda · deepseek-flash", meta: "", messages: [], loading: false, error: null, runId: "run-a" };
  // The stream entry `attachRunStream` installs, minus the transport: these
  // cases drive the reducer directly, like replay-batch.test.js does.
  state.streams[id] = { ...freshStreamingState(id), attached: true };
  return id;
}

beforeEach(() => {
  vi.clearAllMocks();
  invokeMock.mockImplementation(() => new Promise(() => {}));
  fullRenders = vi.fn();
  transcriptRenders = vi.fn();
  benchRenders = vi.fn();
  chatRenders = vi.fn();
  setRenderCallback(fullRenders);
  setTranscriptRenderCallback(transcriptRenders);
  setBenchTranscriptRenderCallback(benchRenders);
  setChatRenderCallback(chatRenders);
  state.streaming = null;
  state.streams = {};
  state.benchTranscript = null;
  state.centerTab = "benchmarks";
  state.viewMode = "chat";
  state.selectedSessionId = "s1";
  state.oxloop = null;
  state.sessions = [{ session_id: "s1", title: "Test", message_count: 0 }];
  state.history = [];
  state.inboxPending = {};
  state.runEfficiency = new Map();
  state.floatWindows = {};
});

afterEach(() => {
  setRenderCallback(null);
  setTranscriptRenderCallback(null);
  setBenchTranscriptRenderCallback(null);
  setChatRenderCallback(null);
  state.streaming = null;
  state.streams = {};
  state.benchTranscript = null;
  state.viewMode = "chat";
});

describe("watched bench cell — delta paints", () => {
  it("a content delta paints the bench section and nothing else", async () => {
    const id = watchCell();
    handleStreamEvent(delta(0), id);
    await tick(PAINT_MS);
    expect(benchRenders).toHaveBeenCalledTimes(1);
    expect(transcriptRenders).not.toHaveBeenCalled();
    expect(chatRenders).not.toHaveBeenCalled();
    expect(fullRenders).not.toHaveBeenCalled();
  });

  it("thinking deltas paint the bench section too", async () => {
    const id = watchCell();
    handleStreamEvent({
      type: "activity",
      payload: { sequence: 1, activity: { type: "reasoning_delta", accumulated: "pondering" } },
    }, id);
    await tick(PAINT_MS);
    expect(benchRenders).toHaveBeenCalledTimes(1);
    expect(fullRenders).not.toHaveBeenCalled();
  });

  it("a burst of deltas coalesces into the throttled paints, not one per frame", async () => {
    const id = watchCell();
    handleStreamEvent(delta(0), id);
    for (let i = 1; i < 8; i++) handleStreamEvent(delta(i), id);
    await tick(PAINT_MS);
    // 8 frames inside one ~40ms window paint AT MOST twice: one paint for the
    // raw text (the trailing-parse cycle re-paints the formatted body once it
    // lands, the same two-step the chat bubble makes). The point the pin
    // holds is the absence of a paint per frame — 8 paints was the old math.
    expect(benchRenders.mock.calls.length).toBeLessThanOrEqual(2);
    expect(benchRenders).toHaveBeenCalled();
  });
});

describe("watched bench cell — wide frames ride the normal ladder", () => {
  it("a status flip takes the chat rung (renderChat routes it to the pane)", async () => {
    const id = watchCell();
    handleStreamEvent({
      type: "activity",
      payload: { sequence: 2, activity: { type: "status", message: "Calling a tool" } },
    }, id);
    await tick(PAINT_MS);
    expect(chatRenders).toHaveBeenCalledTimes(1);
    expect(benchRenders).not.toHaveBeenCalled();
  });

  it("run_started takes the full render, like a viewed thread's run", async () => {
    const id = watchCell();
    handleStreamEvent({
      type: "activity",
      payload: { sequence: 3, activity: { type: "run_started" } },
    }, id);
    await tick(PAINT_MS);
    expect(fullRenders).toHaveBeenCalledTimes(1);
  });
});

describe("watched bench cell — the clamp still holds elsewhere", () => {
  it("an UNwatched background cell's delta paints nothing", async () => {
    watchCell(CELL);
    state.streams[BACKGROUND] = { ...freshStreamingState(BACKGROUND), attached: true };
    handleStreamEvent(delta(0), BACKGROUND);
    await tick(PAINT_MS);
    expect(benchRenders).not.toHaveBeenCalled();
    expect(transcriptRenders).not.toHaveBeenCalled();
    expect(chatRenders).not.toHaveBeenCalled();
    expect(fullRenders).not.toHaveBeenCalled();
  });

  it("a delta for the watched cell after the pane closed paints nothing", async () => {
    const id = watchCell();
    state.viewMode = "chat";
    state.benchTranscript = null;
    handleStreamEvent(delta(0), id);
    await tick(PAINT_MS);
    expect(benchRenders).not.toHaveBeenCalled();
    expect(transcriptRenders).not.toHaveBeenCalled();
    expect(fullRenders).not.toHaveBeenCalled();
  });
});

describe("watched bench cell — catch-up replay holds like a viewed thread's", () => {
  it("collapses a replay burst into one bench paint", async () => {
    const id = watchCell();
    handleStreamEvent(replayedDelta(0), id);
    for (let i = 1; i < 6; i++) handleStreamEvent(replayedDelta(i), id);
    // The hold releases at REPLAY_HOLD_MAX_MS (250ms); the released paint then
    // rides its own throttle window, so the assertion waits out both.
    await tick(PAINT_MS + 400);
    expect(benchRenders).toHaveBeenCalledTimes(1);
  });

  it("paints as soon as the live tail resumes", async () => {
    const id = watchCell();
    for (let i = 0; i < 4; i++) handleStreamEvent(replayedDelta(i), id);
    await tick(PAINT_MS);
    const afterReplay = benchRenders.mock.calls.length;
    handleStreamEvent(delta(0), id);
    await tick(PAINT_MS);
    expect(benchRenders.mock.calls.length).toBe(afterReplay + 1);
  });
});
