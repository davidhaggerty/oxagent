// Streaming render-scope tests (the P0 flash/scroll remediation): the
// high-frequency discrete activities paint through the narrowest scope that
// covers their render target — usage inside the transcript, status/pressure
// in the chat pane — and NEVER the whole app shell. Also pins the one-paint
// finalize: state.streaming clears in the same tick the history reload
// resolves (no 50ms second full render at the exact moment the answer lands).

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state, chat, invokeMock } from "../test/_harness.js";
import { setRenderCallback, setChatRenderCallback, setTranscriptRenderCallback } from "../state.js";
import { renderChat } from "../render/chat.js";

beforeEach(async () => {
  const { resetStreamRenderForTest } = await import("../state/streaming.js");
  resetStreamRenderForTest();
  invokeMock.mockReset();
  invokeMock.mockImplementation(() => Promise.resolve("{}"));
  state.selectedSessionId = "s1";
  state.sessions = [{ session_id: "s1", title: "Test" }];
  state.history = [];
  state.streaming = null;
  state.centerTab = "chat";
  state.viewMode = "chat";
});

afterEach(async () => {
  const { resetStreamRenderForTest } = await import("../state/streaming.js");
  resetStreamRenderForTest();
  vi.useRealTimers();
});

const envelope = (sequence, activity) => ({
  sequence,
  session_id: "s1",
  run_id: "r1",
  swarm: null,
  activity,
});

describe("high-frequency activities paint at the narrowest scope", () => {
  it("context_pressure and status never re-diff the sidebar/footer/inspector", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "Date"] });
    const { freshStreamingState, applyStreamActivityPayload } = await import("../state/streaming.js");
    const full = vi.fn();
    const chatPane = vi.fn();
    const transcript = vi.fn();
    setRenderCallback(full);
    setChatRenderCallback(chatPane);
    setTranscriptRenderCallback(transcript);

    const s = freshStreamingState("s1");
    state.streaming = s;
    let seq = 0;
    const feed = (activity) => applyStreamActivityPayload(s, envelope(++seq, activity));

    // An iteration-boundary pressure snapshot: chat pane only.
    feed({ type: "context_pressure", pressure: 0.5, estimated_tokens: 1000, budget_tokens: 2000, compressed: false });
    feed({ type: "status", message: "Reading files…" });
    vi.advanceTimersByTime(200);
    expect(chatPane).toHaveBeenCalled();
    expect(full).not.toHaveBeenCalled();
    expect(transcript).not.toHaveBeenCalled();

    // A tool cell paints chat-scoped while the inspector is closed — the row
    // list lives in the transcript and the chat pane covers it (the deferred
    // P0-2 item: tool rows were the last high-frequency full-render storm).
    feed({ type: "tool_started", tool_call_id: "c1", tool_name: "read", summary: "reading" });
    vi.advanceTimersByTime(200);
    expect(chatPane).toHaveBeenCalled();
    expect(full).not.toHaveBeenCalled();
  });

  it("tool cells keep the full render only while the Progress HUD float is open", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "Date"] });
    const { freshStreamingState, applyStreamActivityPayload } = await import("../state/streaming.js");
    const full = vi.fn();
    const chatPane = vi.fn();
    const transcript = vi.fn();
    setRenderCallback(full);
    setChatRenderCallback(chatPane);
    setTranscriptRenderCallback(transcript);
    // The Progress HUD float renders the live plan strip outside the chat
    // pane — tool cells keep the full render while it is open. A side panel
    // on any OTHER tab (the registry's Canvas/Review/Explorer) does not
    // upgrade the scope: it holds no live tool view.
    state.floatWindows.progress = { open: true };

    const s = freshStreamingState("s1");
    state.streaming = s;
    let seq = 0;
    const feed = (activity) => applyStreamActivityPayload(s, envelope(++seq, activity));

    feed({ type: "tool_started", tool_call_id: "c2", tool_name: "read", summary: "reading" });
    vi.advanceTimersByTime(200);
    expect(full).toHaveBeenCalled();

    // Closing the float drops back to chat scope for the next cell.
    state.floatWindows.progress = { open: false };
    feed({ type: "tool_completed", tool_call_id: "c2", tool_name: "read", summary: "read", success: true, duration_ms: 5 });
    vi.advanceTimersByTime(200);
    expect(chatPane).toHaveBeenCalled();
  });

  it("an open side panel on a non-live tab does not upgrade tool cells", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "Date"] });
    const { freshStreamingState, applyStreamActivityPayload } = await import("../state/streaming.js");
    const full = vi.fn();
    const chatPane = vi.fn();
    setRenderCallback(full);
    setChatRenderCallback(chatPane);
    state.sidePanel.open = true;
    state.sidePanel.tabs = [{ id: "review", type: "review" }];
    state.sidePanel.activeTabId = "review";

    const s = freshStreamingState("s1");
    state.streaming = s;
    applyStreamActivityPayload(s, envelope(1, { type: "tool_started", tool_call_id: "c3", tool_name: "read", summary: "reading" }));
    vi.advanceTimersByTime(200);
    expect(chatPane).toHaveBeenCalled();
    expect(full).not.toHaveBeenCalled();
  });

  it("todos_updated paints chat-scoped while the Progress HUD stays closed", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "Date"] });
    const { freshStreamingState, applyStreamActivityPayload } = await import("../state/streaming.js");
    const full = vi.fn();
    const chatPane = vi.fn();
    const transcript = vi.fn();
    setRenderCallback(full);
    setChatRenderCallback(chatPane);
    setTranscriptRenderCallback(transcript);

    const s = freshStreamingState("s1");
    // Latch the auto-open (the operator already closed the HUD once this
    // run), so the update repaints only the plan strip in the chat header.
    s.progressHudAutoOpened = true;
    state.streaming = s;
    applyStreamActivityPayload(s, envelope(1, {
      type: "todos_updated",
      todos: [{ id: "t1", title: "step one", status: "in_progress" }],
    }));
    vi.advanceTimersByTime(200);
    expect(chatPane).toHaveBeenCalled();
    expect(full).not.toHaveBeenCalled();
    expect(transcript).not.toHaveBeenCalled();
  });

  it("todos_updated escalates to the full render while the Progress HUD is open", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "Date"] });
    const { freshStreamingState, applyStreamActivityPayload } = await import("../state/streaming.js");
    const full = vi.fn();
    const chatPane = vi.fn();
    const transcript = vi.fn();
    setRenderCallback(full);
    setChatRenderCallback(chatPane);
    setTranscriptRenderCallback(transcript);

    // The HUD is a body-level float window — the chat-scoped paint never
    // renders it, so an open HUD upgrades the scope (upgrade-only rule).
    state.floatWindows.progress = { open: true, pinned: true, x: null, y: null, w: 320, h: 380, z: 0 };
    const s = freshStreamingState("s1");
    s.progressHudAutoOpened = true;
    state.streaming = s;
    applyStreamActivityPayload(s, envelope(1, {
      type: "todos_updated",
      todos: [{ id: "t1", title: "step one", status: "done" }],
    }));
    vi.advanceTimersByTime(200);
    expect(full).toHaveBeenCalled();
    expect(chatPane).not.toHaveBeenCalled();
    expect(transcript).not.toHaveBeenCalled();
    state.floatWindows.progress = { open: false, pinned: false, x: null, y: null, w: 320, h: 380, z: 0 };
  });

  it("usage_captured paints transcript-scoped (the run-cost line is in the bubble)", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "Date"] });
    const { freshStreamingState, applyStreamActivityPayload } = await import("../state/streaming.js");
    const full = vi.fn();
    const chatPane = vi.fn();
    const transcript = vi.fn();
    setRenderCallback(full);
    setChatRenderCallback(chatPane);
    setTranscriptRenderCallback(transcript);

    const s = freshStreamingState("s1");
    s.status = "streaming";
    state.streaming = s;
    applyStreamActivityPayload(s, envelope(1, {
      type: "usage_captured",
      prompt_tokens: 100,
      completion_tokens: 20,
      total_tokens: 120,
      cached_input_tokens: 80,
      cache_write_tokens: 0,
      reasoning_tokens: 0,
      provider_retry_count: 0,
    }));
    vi.advanceTimersByTime(200);
    expect(transcript).toHaveBeenCalled();
    expect(full).not.toHaveBeenCalled();
    expect(chatPane).not.toHaveBeenCalled();
  });

  it("a scope never downgrades: a delta while a chat paint is pending is covered", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "Date"] });
    const { freshStreamingState, applyStreamActivityPayload } = await import("../state/streaming.js");
    const full = vi.fn();
    const chatPane = vi.fn();
    const transcript = vi.fn();
    setRenderCallback(full);
    setChatRenderCallback(chatPane);
    setTranscriptRenderCallback(transcript);

    const s = freshStreamingState("s1");
    state.streaming = s;
    // Chat-scoped first…
    applyStreamActivityPayload(s, envelope(1, { type: "status", message: "reading" }));
    // …then a delta before the paint fires: the pending chat paint covers it.
    applyStreamActivityPayload(s, envelope(2, { type: "content_delta", delta: "x", accumulated: "x" }));
    vi.advanceTimersByTime(200);
    expect(chatPane).toHaveBeenCalledTimes(1);
    expect(transcript).not.toHaveBeenCalled();
    expect(full).not.toHaveBeenCalled();
  });
});

describe("one-paint finalize", () => {
  it("clears state.streaming in the same tick the history reload resolves", async () => {
    const { freshStreamingState, applyStreamActivityPayload } = await import("../state/streaming.js");
    const renders = vi.fn();
    setRenderCallback(renders);
    setChatRenderCallback(null);
    setTranscriptRenderCallback(null);

    const s = freshStreamingState("s1");
    state.streaming = s;
    state.sendingSessions = ["s1"];
    applyStreamActivityPayload(s, envelope(1, {
      type: "run_completed",
      status: "completed",
      content: "final answer",
    }));
    // The terminal frame is sealed; the finalize handoff (history reload →
    // clear + one render) clears WITHOUT a keep-alive timer — the old code
    // held state.streaming through a 50ms setTimeout and painted a second
    // full render at the exact moment the answer landed. Wait for the four
    // history reload to settle, then one tick: the clear must already have
    // happened in the same resolution chain, not on a later timer.
    await vi.waitFor(() => expect(state.historyLoading).toBe(false), { timeout: 2_000, interval: 5 });
    for (let i = 0; i < 5 && state.streaming !== null; i++) await Promise.resolve();
    expect(state.streaming).toBeNull();
    expect(state.sendingSessions).toEqual([]);
    expect(renders).toHaveBeenCalled();
  });

  it("the finalized transcript matches the persisted message (no doubled text)", async () => {
    const { freshStreamingState, applyStreamActivityPayload } = await import("../state/streaming.js");
    setRenderCallback((fn = null) => {});
    setChatRenderCallback(null);
    setTranscriptRenderCallback(null);

    const s = freshStreamingState("s1");
    state.streaming = s;
    applyStreamActivityPayload(s, envelope(1, { type: "content_delta", delta: "hello", accumulated: "hello" }));
    applyStreamActivityPayload(s, envelope(2, {
      type: "run_completed",
      status: "completed",
      content: "final answer",
    }));
    renderChat();
    const duringTerminal = chat.innerHTML;
    expect(duringTerminal).toContain("final answer");
    expect((duringTerminal.match(/final answer/g) || []).length).toBe(1);
    // Once the reload settles, the clear is immediate — the bubble yields to
    // the persisted transcript in the same handoff.
    await vi.waitFor(() => expect(state.historyLoading).toBe(false), { timeout: 2_000, interval: 5 });
    for (let i = 0; i < 5 && state.streaming !== null; i++) await Promise.resolve();
    // History reload resolves with "{}" → empty history; the live bubble is
    // gone and it never rendered the text twice on the way out.
    renderChat();
    expect((chat.innerHTML.match(/final answer/g) || []).length).toBe(0);
  });
});

describe("the paint floor is 30 fps for every stream scope", () => {
  it("a continuous delta stream paints the transcript at least 30 times a second", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "Date"] });
    const { freshStreamingState, applyStreamActivityPayload } = await import("../state/streaming.js");
    const transcript = vi.fn();
    setRenderCallback(vi.fn());
    setChatRenderCallback(vi.fn());
    setTranscriptRenderCallback(transcript);

    const s = freshStreamingState("s1");
    state.streaming = s;
    let seq = 0;
    // One delta per animation frame for one second (60 frames).
    for (let i = 0; i < 60; i++) {
      applyStreamActivityPayload(s, envelope(++seq, {
        type: "content_delta", delta: "x", accumulated: "x".repeat(i + 1),
      }));
      vi.advanceTimersByTime(16);
    }
    expect(transcript.mock.calls.length).toBeGreaterThanOrEqual(30);
  });

  it("a continuous chat-scope stream paints the chat rung at least 30 times a second", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "Date"] });
    const { freshStreamingState, applyStreamActivityPayload } = await import("../state/streaming.js");
    const chatPane = vi.fn();
    setRenderCallback(vi.fn());
    setChatRenderCallback(chatPane);
    setTranscriptRenderCallback(vi.fn());

    const s = freshStreamingState("s1");
    state.streaming = s;
    let seq = 0;
    for (let i = 0; i < 60; i++) {
      applyStreamActivityPayload(s, envelope(++seq, {
        type: "status", message: `step ${i}`,
      }));
      vi.advanceTimersByTime(16);
    }
    expect(chatPane.mock.calls.length).toBeGreaterThanOrEqual(30);
  });
});
