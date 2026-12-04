// The streaming render scope split: TEXT deltas (content/reasoning) paint
// through the transcript-SCOPED render — the composer, sidebar, header,
// footer, and inspector are never re-diffed by token arrivals. Every other
// activity (tools, approvals, pressure, todos, terminal frames) takes the
// full render, since it touches surfaces outside the transcript. A pending
// scoped paint is upgraded to full by any later full-scope event (scope only
// ever upgrades, never downgrades).
//
// Drives the real streamSend channel path with the harness invoke mock and
// counts paints via the registered render callbacks.
//
// Each test waits out the stream throttle window (STREAM_RENDER_MIN_MS) after
// the send before snapshotting: a forced frame is throttled like any other, so
// the send's optimistic full render lands inside that window rather than
// synchronously. The baseline is taken after the send's own frame has painted,
// so each assertion still measures only the frames that test emits.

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
  // The chat-scoped callback, wired exactly like main.js. Without it, every
  // chat-scoped paint (tool cells, loadSession's early transcript paint, the
  // deferred pill hydration) degrades to a FULL render and the counts below
  // assert the degraded shape instead of the production scope ladder.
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
  channel = null;
  resolveInvoke = null;
});

afterEach(async () => {
  // Drain late timers (loadSession's deferred pill hydration schedules a
  // ~100ms idle fallback) into THIS test's torn-down callbacks, so a leaked
  // timer can't fire a render into the next test's fresh mocks.
  await tick(300);
  setRenderCallback(null);
  setTranscriptRenderCallback(null);
  setChatRenderCallback(null);
});

function emit(activity, sequence = 1) {
  channel.onmessage({ type: "activity", payload: { sequence, activity } });
}

describe("streaming render scope", () => {
  it("paints content + reasoning deltas through the transcript scope only", async () => {
    const send = streamSend("hi");
    await tick(250);
    // The send's optimistic frame is a forced FULL render (composer flips
    // busy) — exactly one.
    const fullAfterSend = fullRenders.mock.calls.length;
    expect(fullAfterSend).toBeGreaterThan(0);

    emit({ type: "reasoning_delta", accumulated: "thinking" }, 1);
    emit({ type: "content_delta", accumulated: "Hello" }, 2);
    emit({ type: "content_delta", accumulated: "Hello world" }, 3);
    await tick(250); // > STREAM_RENDER_MIN_MS (100ms) + rAF
    expect(scopedRenders).toHaveBeenCalled();
    expect(fullRenders.mock.calls.length).toBe(fullAfterSend);

    resolveInvoke();
    await send;
  });

  // F-DP-29: the folded rows own the streaming text. Appending every delta
  // into s.content as well kept the whole run's text resident TWICE (the
  // legacy fixed-slot render that reads s.content never mounts once rows
  // exist). The whole-run mirror is fed only by the terminal frame's full
  // content (run_completed), never per delta.
  it("content deltas land in rows only — the run-level mirror stays empty", async () => {
    const send = streamSend("hi");
    await tick(250);
    // finally: the stream must settle even when an assertion below fails —
    // an abandoned in-flight send blocks every later test's streamSend.
    try {
      emit({ type: "content_delta", accumulated: "Hello" }, 1);
      emit({ type: "content_delta", accumulated: "Hello world" }, 2);
      const s = state.streaming;
      expect((s.events || []).some((row) => (row.text || "").trim())).toBe(true);
      expect(s.content || "").toBe("");
    } finally {
      resolveInvoke();
      await send;
    }
  });

  it("a background thread's deltas never paint the viewed transcript (F-DP-27)", async () => {
    const send = streamSend("hi");
    await tick(250);
    const fullAfterSend = fullRenders.mock.calls.length;
    const scopedAfterSend = scopedRenders.mock.calls.length;
    // The operator switches to another thread mid-run: the background run's
    // rows still fold and parse (the bubble renders from them on switch),
    // but repainting the VIEWED transcript for another session's delta
    // rebuilt an unchanged string at ~10 Hz.
    state.selectedSessionId = "s2";
    emit({ type: "reasoning_delta", accumulated: "thinking" }, 1);
    emit({ type: "content_delta", accumulated: "Hello" }, 2);
    emit({ type: "content_delta", accumulated: "Hello world" }, 3);
    await tick(250);
    expect(scopedRenders.mock.calls.length).toBe(scopedAfterSend);
    expect(fullRenders.mock.calls.length).toBe(fullAfterSend);
    // Settle through the viewed-session finalize path — the background
    // branch's full-app refresh fans out into timers this harness doesn't
    // own; the asserts above already ran with s2 selected.
    state.selectedSessionId = "s1";
    resolveInvoke();
    await send;
    await tick(300);
  });

  it("upgrades a pending scoped paint when a non-delta activity lands", async () => {
    const send = streamSend("hi");
    await tick(250);
    const fullAfterSend = fullRenders.mock.calls.length;
    const chatAfterSend = chatRenders.mock.calls.length;

    emit({ type: "content_delta", accumulated: "Hello" }, 1);
    // A tool event renders outside the transcript too (the tool cell + plan
    // strip) but inside the chat pane — the pending transcript-scoped paint
    // upgrades to the CHAT scope (full only while the Activity panel or the
    // Progress HUD is open; toolCellScope).
    emit({ type: "tool_started", tool_call_id: "c1", tool_name: "read", summary: "read x" }, 2);
    await tick(250);
    expect(chatRenders.mock.calls.length).toBeGreaterThan(chatAfterSend);
    expect(fullRenders.mock.calls.length).toBe(fullAfterSend);
    expect(scopedRenders).not.toHaveBeenCalled();

    resolveInvoke();
    await send;
  });

  it("paints approvals through the full scope (the floater lives in the composer)", async () => {
    const send = streamSend("hi");
    await tick(250);
    const fullAfterSend = fullRenders.mock.calls.length;

    emit({ type: "content_delta", accumulated: "Hello" }, 1);
    emit({ type: "approval_requested", approval_id: "a1", tool_call_id: "c1", tool_name: "process_exec", preview: "ls" }, 2);
    await tick(250);
    expect(fullRenders.mock.calls.length).toBe(fullAfterSend + 1);
    expect(scopedRenders).not.toHaveBeenCalled();

    resolveInvoke();
    await send;
  });
});
