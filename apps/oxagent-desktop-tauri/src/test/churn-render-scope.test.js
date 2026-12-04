// The churn render scope: a background thread's run
// terminal used to re-patch all nine panes twice — the finalize tail called
// `requestRender()` unconditionally on both the refresh branch and the stream
// teardown — and the render signature folded EVERY thread's stream entry into
// the view slice, so the terminal's bookkeeping alone stripped the paint of
// its rail eligibility. A parallel-run churn window therefore re-diffed the
// whole app once per completion for one sidebar row's status pill.
//
// The contract now: the signature's stream slice covers the VIEWED thread
// only, and the finalize tail paints through `maybeRender` — a background
// terminal's delta is its sessions-slice row, so the rail scope (activity
// rail + sidebar) takes it and the teardown usually carries no delta at all.
// The viewed thread keeps its full paints: the history swap and the composer
// swap are real full-render surfaces.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock } from "./_harness.js";
import { streamSend } from "../state/streaming.js";
import { renderSignature, markRendered, setRenderCallback, setSidebarRenderCallback, setChatRenderCallback } from "../state/render-scheduling.js";

let channel = null;
let resolveInvoke = null;
let fullRenders = null;
let railRenders = null;
let chatRenders = null;

const tick = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

let bgActiveInList = true;
const sessionsPayload = () => JSON.stringify({
  sessions: [
    { session_id: "s1", title: "Viewed", updated_at: "2026-10-06T00:00:00Z", active: false },
    { session_id: "bg", title: "Bg", updated_at: "2026-10-06T00:00:05Z", active: bgActiveInList },
  ],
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
        return Promise.resolve({ status: 200, body: sessionsPayload() });
      }
      return Promise.resolve({ status: 200, body: "{}" });
    }
    return Promise.resolve("{}");
  });
  fullRenders = vi.fn();
  railRenders = vi.fn();
  chatRenders = vi.fn();
  setRenderCallback(fullRenders);
  setSidebarRenderCallback(railRenders);
  // Wired exactly like main.js: without the chat rung the terminal's parse
  // paint degrades to a full render and the assertions count the wrong thing.
  setChatRenderCallback(chatRenders);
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

describe("churn render scope — a background terminal paints the rail, not the app", () => {
  it("signature: background stream bookkeeping is invisible; the viewed entry is not", () => {
    state.streams = {
      s1: { sessionId: "s1", status: "streaming", content: "" },
      bg: { sessionId: "bg", status: "streaming", content: "" },
    };
    const base = renderSignature(state);
    // The background entry cycling through every live phase moves nothing.
    state.streams.bg.status = "thinking";
    expect(renderSignature(state)).toBe(base);
    state.streams.bg.status = "done";
    expect(renderSignature(state)).toBe(base);
    delete state.streams.bg;
    expect(renderSignature(state)).toBe(base);
    // The viewed entry is the composer/banner/error surface's truth: it moves.
    state.streams.s1.status = "done";
    expect(renderSignature(state)).not.toBe(base);
  });

  it("background terminal: one rail-scoped paint, zero full renders", async () => {
    const sendDone = streamSend("go", [], { sessionId: "bg" });
    // Outlive the send's own throttled start-up paint (~100 ms window) so the
    // baseline judges the terminal alone.
    await tick(300);
    expect(state.streams.bg).toBeTruthy();
    // Baseline after the send's own start-up paint: the terminal is judged alone.
    fullRenders.mockClear();
    railRenders.mockClear();
    chatRenders.mockClear();
    markRendered();

    bgActiveInList = false; // the gateway's row flips with the terminal
    channel.onmessage({
      type: "activity",
      payload: { sequence: 1, activity: { type: "run_completed", status: "completed", content: "done" } },
    });
    resolveInvoke();
    await sendDone;
    await tick(20);

    expect(fullRenders).not.toHaveBeenCalled();
    expect(railRenders).toHaveBeenCalledTimes(1);
  });

  it("viewed terminal: the composer swap still takes its full render", async () => {
    const sendDone = streamSend("go");
    await tick(300);
    expect(state.streams.s1).toBeTruthy();
    fullRenders.mockClear();
    railRenders.mockClear();
    markRendered();

    channel.onmessage({
      type: "activity",
      payload: { sequence: 1, activity: { type: "run_completed", status: "completed", content: "done" } },
    });
    resolveInvoke();
    await sendDone;
    await tick(20);

    // The viewed thread's stream-entry teardown is a real full-render delta
    // (composer Stop → Send); the scope ladder must not swallow it.
    expect(fullRenders).toHaveBeenCalled();
  });
});
