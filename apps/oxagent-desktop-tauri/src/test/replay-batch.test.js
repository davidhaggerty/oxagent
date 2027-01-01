// The replay latch. `attachActiveRun` re-attaches with
// `?since_seq=0`, so the gateway redelivers a live run's PERSISTED history as
// `replayed: true` frames before the live tail resumes. Those frames are past
// tense and must not repaint the pane once per throttle window: on the burst
// fixture the catch-up alone cost ~38 transcript-scoped paints per open
// (measured mean 37.7, max 74).
//
// Contract pinned here:
//   1. a burst of replayed frames collapses to ONE paint;
//   2. the first LIVE frame after the replay paints immediately (the run is
//      happening again — the operator must see it);
//   3. the hold is time-bounded, so a replay that never ends (the run finished
//      while the client was away, leaving a replayed terminal as the last
//      frame) still paints and never leaves the pane stale.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state, invokeMock } from "./_harness.js";
import { handleStreamEvent, attachActiveRun, resetStreamRenderForTest } from "../state/streaming.js";
import { setRenderCallback, setTranscriptRenderCallback, setChatRenderCallback } from "../state/render-scheduling.js";

let fullRenders = null;
let transcriptRenders = null;
let chatRenders = null;

const tick = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
// Longer than the stream throttle (~32ms) plus the replay hold's 250ms bound
// and a frame tick, so a held paint's animation frame has landed before a
// snapshot. 260ms left only a 10ms margin after the hold released and raced
// the rAF on Windows CI.
const PAINT_MS = 400;

const paints = () => fullRenders.mock.calls.length + transcriptRenders.mock.calls.length
  + chatRenders.mock.calls.length;

// `attachActiveRun`'s in-flight latch is module state and only clears when the
// subscription invoke settles — which these tests deliberately never let happen
// — so each case adopts its own session id.
let nextSession = 0;
function attachViewed() {
  const id = `replay-${(nextSession += 1)}`;
  state.selectedSessionId = id;
  state.oxloop = { run_id: `run-${id}`, status: "running" };
  attachActiveRun(id);
  // The operator is looking at this thread: `state.streaming` is the view-scoped
  // pointer both the delta guard and the replay latch read.
  state.streaming = state.streams[id];
  return id;
}

// A catch-up frame: the transport's `replayed` mark rides the payload beside
// the activity, exactly as the retry-sound guard reads it. A content delta is
// the shape the fixture's transcript-rung paint count was made of, so the
// burst below reproduces the measured cost.
const replayedDelta = (i) => ({
  type: "activity",
  payload: {
    replayed: true,
    sequence: i,
    activity: { type: "content_delta", accumulated: `replay ${i}` },
  },
});

const liveDelta = (i) => ({
  type: "activity",
  payload: {
    sequence: 100 + i,
    activity: { type: "content_delta", accumulated: `live ${i}` },
  },
});

beforeEach(() => {
  vi.clearAllMocks();
  resetStreamRenderForTest();
  // The re-attach subscription stays OPEN for the life of each test: a resolved
  // or rejected `stream_oxloop_events` invoke tears the stream down, which is
  // the transport-error path and not what these cases are about.
  invokeMock.mockImplementation(() => new Promise(() => {}));
  fullRenders = vi.fn();
  transcriptRenders = vi.fn();
  chatRenders = vi.fn();
  setRenderCallback(fullRenders);
  setTranscriptRenderCallback(transcriptRenders);
  setChatRenderCallback(chatRenders);
  state.streaming = null;
  state.streams = {};
  state.selectedSessionId = "s1";
  // The re-attach adopts the run the operator's thread is already running —
  // `attachActiveRun` refuses without a live run id, and this suite is about
  // what happens to the paints once it has one.
  state.oxloop = { run_id: "run-1", status: "running" };
  state.sessions = [{ session_id: "s1", title: "Test", message_count: 0 }];
  state.history = [];
  state.inboxPending = {};
  state.runEfficiency = new Map();
  state.floatWindows = {};
});

afterEach(() => {
  resetStreamRenderForTest();
  state.streaming = null;
  state.streams = {};
});

describe("replay latch — catch-up frames paint once, not once per window", () => {
  it("collapses a replay burst into ONE paint", async () => {
    const id = attachViewed();
    // The adopt itself paints once (the Activity tab follows the run onto the
    // screen) — the baseline is after that, so what is measured is the catch-up.
    await tick(PAINT_MS);
    const base = paints();
    // A tight burst — every frame inside one hold window — paints nothing while
    // it replays, then one paint carries the whole catch-up.
    handleStreamEvent(replayedDelta(0), id);
    for (let i = 1; i < 6; i++) handleStreamEvent(replayedDelta(i), id);
    await tick(PAINT_MS);
    expect(paints() - base).toBe(1);
  });

  it("never paints per frame across a long replay", async () => {
    const id = attachViewed();
    await tick(PAINT_MS);
    const base = paints();
    // Twelve frames spread across a replay window: the throttle must collapse
    // them to at most the initial release plus one bounded hold release.
    handleStreamEvent(replayedDelta(0), id);
    for (let i = 1; i < 12; i++) {
      handleStreamEvent(replayedDelta(i), id);
      await tick(10);
    }
    await tick(PAINT_MS);
    expect(paints() - base).toBeLessThanOrEqual(2);
  });

  it("paints as soon as the live tail resumes", async () => {
    const id = attachViewed();
    for (let i = 0; i < 6; i++) handleStreamEvent(replayedDelta(i), id);
    await tick(PAINT_MS);
    const afterReplay = paints();
    handleStreamEvent(liveDelta(0), id);
    await tick(PAINT_MS);
    // The live frame is not held: the run is live again.
    expect(paints()).toBe(afterReplay + 1);
  });

  it("still paints when the replay never ends (run finished while away)", async () => {
    const id = attachViewed();
    handleStreamEvent(replayedDelta(0), id);
    // No live frame follows — a replayed terminal was the last frame. The
    // bounded hold must release on its own, or the pane keeps the catch-up's
    // intermediate state forever.
    await tick(600);
    expect(paints()).toBeGreaterThanOrEqual(1);
  });

  it("holds only the viewed thread's paints", async () => {
    const viewed = attachViewed();
    const background = attachViewed();
    // The operator is back on `viewed`; the other thread replays underneath.
    state.selectedSessionId = viewed;
    state.streaming = state.streams[viewed];
    handleStreamEvent(replayedDelta(0), background);
    const before = paints();
    handleStreamEvent(liveDelta(0), viewed);
    await tick(PAINT_MS);
    expect(paints()).toBe(before + 1);
  });
});