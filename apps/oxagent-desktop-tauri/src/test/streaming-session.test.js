// Session-hygiene coverage for the streaming client: the context-pressure toast
// and the per-run warning latch. These exercise streamSend end-to-end, so they
// live in their OWN file (mirroring streaming-drop.test.js): streaming.test.js's
// "drains queued messages" case leaves a drain stream pending indefinitely,
// which wedges the module-level `submitting` latch in streaming.js. Vitest
// isolates each test file's module registry, so this file gets a fresh
// streaming.js whose latch is clean.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock } from "./_harness.js";
import { contextFrame, resetContextStoreForTest } from "../state/context-usage.js";

let channel = null;
let resolveInvoke = null;

beforeEach(() => {
  invokeMock.mockReset();
  invokeMock.mockImplementation((cmd, opts) => {
    if (cmd === "stream_agent_activity") {
      channel = opts?.onEvent;
      return new Promise((r) => { resolveInvoke = r; });
    }
    return Promise.resolve("{}");
  });
  state.streaming = null;
  state.sendingSessionId = null;
  nextSequence = 1;
  state.lastUserMessageBySession = {};
  state.selectedSessionId = "s1";
  state.error = null;
  state.toasts = [];
  state.sessions = [{ session_id: "s1", title: "Test", message_count: 0 }];
  state.history = [];
  state.drafts = {};
  state.attachments = [];
  state.messageQueue = {};
  resetContextStoreForTest();
  state.editingMessageIndex = null;
  state.composerMode = {};
  state.fleet = { selected_agent_id: null };
  channel = null;
  resolveInvoke = null;
});

// Emit a synthetic ActivityStreamEvent into the captured Channel's onmessage.
// Sequences auto-increment because the reducer drops stale/duplicate
// sequences (streaming-order plan Phase 5) — a constant 0 would read as a
// replay of the first frame.
let nextSequence = 1;
function emitActivity(activity, sequence = nextSequence++) {
  channel?.onmessage?.({
    type: "activity",
    payload: { sequence, session_id: "s1", run_id: "r1", activity },
  });
}

const pressureToasts = () => state.toasts.filter((t) => /almost full|compressed/i.test(t.message));

describe("context-pressure toast — only for the viewed session", () => {
  it("fires the compression toast when the run is on the viewed session", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    emitActivity({ type: "context_pressure", pressure: 0.95, estimated_tokens: 29000, budget_tokens: 32000, compressed: true });
    expect(pressureToasts()).toHaveLength(1);

    resolveInvoke();
    await sendPromise;
  });

  it("does NOT fire when the run is on a different (background) session", async () => {
    // A background run on s1 compresses its history while the viewer has
    // switched to s2. The toast must not fire — it's about a thread the user
    // isn't looking at.
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    // Switch the viewer to a different session BEFORE the pressure event lands.
    state.selectedSessionId = "s2";
    emitActivity({ type: "context_pressure", pressure: 0.95, estimated_tokens: 29000, budget_tokens: 32000, compressed: true });
    expect(pressureToasts()).toHaveLength(0);

    resolveInvoke();
    await sendPromise;
  });
});

describe("context-pressure warning latch — reset per run, not globally", () => {
  it("a fresh run on a new session warns even after a prior run already warned", async () => {
    // Regression for the former module-level pressureWarned latch: run 1 on s1
    // set it true, and since it was shared across sessions, a later run on s2
    // that genuinely crossed the threshold was suppressed. The latch now lives
    // on each stream object, so s2's run warns independently.
    const { streamSend } = await import("../state/streaming.js");

    // Run 1 on s1 — high pressure, should warn once.
    state.selectedSessionId = "s1";
    const send1 = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    emitActivity({ type: "context_pressure", pressure: 0.95, estimated_tokens: 29000, budget_tokens: 32000, compressed: false });
    expect(pressureToasts()).toHaveLength(1);
    resolveInvoke();
    await send1;
    await vi.waitFor(() => expect(state.streaming).toBeNull());

    // Fresh run on s2 — must be able to warn again (latch is per-run now).
    state.selectedSessionId = "s2";
    state.toasts = [];
    const send2 = streamSend("Hi again");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    emitActivity({ type: "context_pressure", pressure: 0.95, estimated_tokens: 29000, budget_tokens: 32000, compressed: false });
    expect(pressureToasts()).toHaveLength(1);

    resolveInvoke();
    await send2;
  });
});

describe("compression toast — per-run, not per-session", () => {
  it("does NOT re-fire on a later run whose frames say compressed: false", async () => {
    // The compressed flag is per-run: a run that didn't compact carries
    // compressed: false, and false frames stay silent even on a session
    // whose earlier run compacted — the toast reads the run's own bit,
    // never the session's lifetime compaction ratio.
    const { streamSend } = await import("../state/streaming.js");

    // Run 1 — compacts (compressed: true): the toast fires once.
    const send1 = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    emitActivity({ type: "context_pressure", pressure: 0.95, estimated_tokens: 29000, budget_tokens: 32000, compressed: true });
    expect(pressureToasts()).toHaveLength(1);
    resolveInvoke();
    await send1;
    await vi.waitFor(() => expect(state.streaming).toBeNull());

    // Run 2 on the SAME session — the run did not compact, so its
    // frames carry compressed: false (low pressure, no warning
    // either). No re-announcement.
    state.toasts = [];
    const send2 = streamSend("Hi again");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    emitActivity({ type: "context_pressure", pressure: 0.3, estimated_tokens: 10000, budget_tokens: 32000, compressed: false });
    emitActivity({ type: "context_pressure", pressure: 0.4, estimated_tokens: 12000, budget_tokens: 32000, compressed: false });
    expect(pressureToasts()).toHaveLength(0);

    resolveInvoke();
    await send2;
  });
});

describe("usage_captured — per-run usage accumulation", () => {
  it("accumulates totals across turns onto the streaming state", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    // Two provider turns, each with a cache breakdown.
    emitActivity({ type: "usage_captured", prompt_tokens: 1200, completion_tokens: 300, total_tokens: 1500, reasoning_tokens: 80, cached_input_tokens: 900, cache_write_tokens: 300, provider_retry_count: 2 });
    emitActivity({ type: "usage_captured", prompt_tokens: 2000, completion_tokens: 500, total_tokens: 2500, reasoning_tokens: 120, cached_input_tokens: 1500, cache_write_tokens: 500, provider_retry_count: 1 });

    // The line reflects the whole run (sums), not the last turn — and it
    // carries no cost field: this app meters tokens, never money.
    expect(state.streaming.usage).toEqual({
      prompt: 3200, completion: 800, total: 4000, cached: 2400, writes: 800, reasoning: 200, retries: 3,
      calls: 2,
      decodeMs: 0, reasoningMs: 0, contentMs: 0, firstTokenMs: null,
      decodeTokens: 0, decodeCalls: 0, phaseReasoningTokens: 0, phaseContentTokens: 0,
      latencySumMs: 0, connectSumMs: 0, firstTokenSumMs: 0, latencyCalls: 0,
    });

    resolveInvoke();
    await sendPromise;
  });

  it("tolerates frames without a cache breakdown", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    // Provider reported no cache fields — cached stays 0, no crash.
    emitActivity({ type: "usage_captured", prompt_tokens: 500, completion_tokens: 100, total_tokens: 600 });
    expect(state.streaming.usage).toEqual({
      prompt: 500, completion: 100, total: 600, cached: 0, writes: 0, reasoning: 0, retries: 0,
      calls: 1,
      decodeMs: 0, reasoningMs: 0, contentMs: 0, firstTokenMs: null,
      decodeTokens: 0, decodeCalls: 0, phaseReasoningTokens: 0, phaseContentTokens: 0,
      latencySumMs: 0, connectSumMs: 0, firstTokenSumMs: 0, latencyCalls: 0,
    });

    resolveInvoke();
    await sendPromise;
  });

  it("accumulates stream windows and keeps the run's first first-token", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    // Two measured turns: windows sum, firstTokenMs keeps the EARLIEST
    // call's latency (the run's first token), not the latest turn's. Both
    // calls measured the connect AND first-token window, so both join the
    // latency cohort and its sums.
    emitActivity({ type: "usage_captured", completion_tokens: 300, stream_decode_ms: 6_000, reasoning_decode_ms: 4_000, content_decode_ms: 2_000, stream_open_ms: 120, first_token_ms: 340, total_tokens_source: "provider_reported" });
    emitActivity({ type: "usage_captured", completion_tokens: 500, stream_decode_ms: 4_000, reasoning_decode_ms: 1_000, content_decode_ms: 3_000, stream_open_ms: 80, first_token_ms: 210, total_tokens_source: "provider_reported" });
    expect(state.streaming.usage).toMatchObject({
      completion: 800,
      decodeMs: 10_000,
      reasoningMs: 5_000,
      contentMs: 5_000,
      decodeTokens: 800,
      phaseReasoningTokens: 0,
      phaseContentTokens: 800,
      firstTokenMs: 340,
      latencySumMs: 750,
      connectSumMs: 200,
      firstTokenSumMs: 550,
      latencyCalls: 2,
    });

    resolveInvoke();
    await sendPromise;
  });

  it("keeps a call's tokens out of a rate it was never timed for", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    // The mixed-cohort fixture: a streamed call (100 completion tokens over
    // 1s of decode) beside a whole-turn call that measured no window but
    // still reported 500 completion tokens.
    //
    // The run's token total counts both (they were really produced), but the
    // rate's numerator holds only the streamed call's 100 tokens: dividing
    // the run's 600 by the 1s window would report 600 tok/s for a response
    // nobody timed.
    emitActivity({ type: "usage_captured", completion_tokens: 100, stream_decode_ms: 1_000, content_decode_ms: 1_000, total_tokens_source: "provider_reported" });
    emitActivity({ type: "usage_captured", completion_tokens: 500, total_tokens_source: "provider_reported" });
    expect(state.streaming.usage).toMatchObject({
      completion: 600,
      decodeMs: 1_000,
      decodeTokens: 100,
      phaseContentTokens: 100,
    });

    resolveInvoke();
    await sendPromise;
  });

  it("keeps a turn whose usage was never counted out of the rate", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    // A provider that never sent the terminal usage chunk: a real 10s
    // window, zero tokens, and "unknown" provenance. Its window and its
    // tokens leave the cohort together — a zero numerator over a real
    // window is a fabricated speed, not a slow one.
    emitActivity({ type: "usage_captured", completion_tokens: 0, stream_decode_ms: 10_000, content_decode_ms: 10_000, total_tokens_source: "unknown" });
    // The counted call beside it: 100 tokens over 1s.
    emitActivity({ type: "usage_captured", completion_tokens: 100, stream_decode_ms: 1_000, content_decode_ms: 1_000, total_tokens_source: "provider_reported" });
    expect(state.streaming.usage).toMatchObject({
      completion: 100,
      decodeMs: 1_000,
      decodeTokens: 100,
      phaseContentTokens: 100,
    });

    resolveInvoke();
    await sendPromise;
  });

  it("keeps a phase's tokens on the cohort that measured its window", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    // One call measured the reasoning phase (120 reasoning tokens over 5s)
    // and the content phase (180 content tokens over 3s); the second call
    // measured neither and reported 200 completion tokens, 80 of them
    // reasoning. Its tokens join neither phase's rate.
    emitActivity({ type: "usage_captured", completion_tokens: 300, reasoning_tokens: 120, reasoning_decode_ms: 5_000, content_decode_ms: 3_000, stream_decode_ms: 8_000, total_tokens_source: "provider_reported" });
    emitActivity({ type: "usage_captured", completion_tokens: 200, reasoning_tokens: 80, total_tokens_source: "provider_reported" });
    expect(state.streaming.usage).toMatchObject({
      reasoning: 200,
      reasoningMs: 5_000,
      phaseReasoningTokens: 120,
      contentMs: 3_000,
      phaseContentTokens: 180,
      decodeTokens: 300,
    });

    resolveInvoke();
    await sendPromise;
  });

  it("counts the calls that joined the rate's cohort", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    // One call measured a decode window with a counted usage; the second
    // reported tokens but measured no window, and the third measured a
    // window whose usage was never counted. Only the first joins the rate's
    // cohort — the count the line's coverage clause names.
    emitActivity({ type: "usage_captured", completion_tokens: 300, stream_decode_ms: 6_000, total_tokens_source: "provider_reported" });
    emitActivity({ type: "usage_captured", completion_tokens: 200, total_tokens_source: "provider_reported" });
    emitActivity({ type: "usage_captured", completion_tokens: 0, stream_decode_ms: 9_000, total_tokens_source: "unknown" });
    expect(state.streaming.usage).toMatchObject({
      calls: 3,
      decodeCalls: 1,
      decodeMs: 6_000,
      decodeTokens: 300,
    });

    resolveInvoke();
    await sendPromise;
  });

  it("excludes a call missing either latency window from the cohort", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    // A call that measured only one window joins no cohort — averaging it
    // against a zero-filled partner would understate the wait. Its tokens
    // still count, and the run's first-token fact still records.
    emitActivity({ type: "usage_captured", completion_tokens: 300, first_token_ms: 340 });
    emitActivity({ type: "usage_captured", completion_tokens: 300, stream_open_ms: 120 });
    expect(state.streaming.usage).toMatchObject({
      calls: 2,
      completion: 600,
      firstTokenMs: 340,
      latencySumMs: 0,
      connectSumMs: 0,
      firstTokenSumMs: 0,
      latencyCalls: 0,
    });

    resolveInvoke();
    await sendPromise;
  });
});

describe("finalizeStream timer — reference-checks the prior stream, not whatever replaced it", () => {
  it("does not clear a new run's streaming state when the prior finalize timer fires", async () => {
    // Regression for the finalizeStream 50ms timeout: the timer must check the
    // run it belongs to, not "whatever state.streaming is" when it fires.
    // When a queued follow-up installs a NEW streaming object
    // before the prior timer fires, a blind clear would nuke the new run mid-stream.
    //
    // We exercise this directly: complete a run (finalizeStream schedules the
    // 50ms clear), then replace state.streaming with a fresh "run 2" object
    // before the timer fires, and assert the timer leaves it alone.
    const { streamSend } = await import("../state/streaming.js");
    const firstSend = streamSend("first");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    emitActivity({ type: "run_completed", status: "completed", content: "done", reasoning: null, error: null });
    resolveInvoke();
    await firstSend;

    // The prior run's finalizeStream scheduled a 50ms clear. Before it fires,
    // simulate a queued follow-up installing a brand-new streaming object.
    const runTwo = {
      sessionId: "s1",
      status: "streaming",
      content: "second turn in flight",
      lastMessage: "second follow-up",
    };
    state.streaming = runTwo;

    // Wait past the 50ms finalize window. The timer must NOT clear runTwo —
    // it references the prior (terminal) stream, not this new object.
    await new Promise((r) => setTimeout(r, 80));
    expect(state.streaming).toBe(runTwo);
    expect(state.streaming.lastMessage).toBe("second follow-up");
  });

  // R14 (client defense): a run cancelled while its approval card is up never
  // emits approval_resolved — the broker denies silently server-side. The
  // terminal run_completed must retire the cards with the turn so no dead
  // floater outlives its run.
  it("retires pending approval cards on run_completed (cancelled)", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("approval run");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    emitActivity({
      type: "approval_requested",
      approval_id: "ap-1",
      tool_call_id: "call-1",
      tool_name: "process_exec",
      preview: "ls",
      arguments_json: null,
      reason: null,
    });
    expect(state.streaming.pendingApprovals).toHaveLength(1);
    expect(state.streaming.pendingApproval?.approvalId).toBe("ap-1");

    emitActivity({ type: "run_completed", status: "cancelled", content: "", reasoning: null, error: null });
    expect(state.streaming.status).toBe("stopped");
    expect(state.streaming.pendingApprovals).toEqual([]);
    expect(state.streaming.pendingApproval).toBeNull();

    resolveInvoke();
    await sendPromise;
  });
});

// The stale-ring fix: a compaction lands BETWEEN context_pressure frames (the
// loop emits at run start + iteration boundaries), so the frame that follows a
// compaction is the PRE-compact reading — the exact red frame that tripped it.
// The projection only grows between frames, so a material drop IS the
// compaction signature: refetch the authoritative totals from
// GET /sessions/:id/context and repaint the frame from them.
describe("context-pressure compaction drop — refetch authoritative totals", () => {
  // Route gateway_request at the mock and record the paths it served.
  function mockGateway(contextPayload) {
    const paths = [];
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "stream_agent_activity") {
        channel = opts?.onEvent;
        return new Promise((r) => { resolveInvoke = r; });
      }
      if (cmd === "gateway_request") {
        paths.push(opts?.path);
        return Promise.resolve({ status: 200, body: JSON.stringify(contextPayload) });
      }
      return Promise.resolve("{}");
    });
    return paths;
  }

  const refreshedContext = {
    context: {
      total_estimated_tokens: 32000,
      projected_total_tokens: 42000,
      budget_tokens: 131000,
      context_window_tokens: 262000,
      estimated_tokens_source: "provider_anchored",
    },
  };

  it("a >20% token drop between frames refetches /context and repaints the frame", async () => {
    const paths = mockGateway(refreshedContext);
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    emitActivity({ type: "context_pressure", pressure: 0.76, estimated_tokens: 100000, budget_tokens: 131000, window_tokens: 262000 });
    // 40k after 100k — the compaction signature (well under the 0.8 ratio).
    emitActivity({ type: "context_pressure", pressure: 0.31, estimated_tokens: 40000, budget_tokens: 131000, window_tokens: 262000 });
    await vi.waitFor(() => expect(contextFrame("s1")?.tokens).toBe(42000));
    expect(paths.some((p) => p?.includes("/sessions/s1/context"))).toBe(true);
    // The frame is the refreshed totals — projection basis, real budget/window,
    // and the chars÷4 estimate riding along for the meter's title.
    expect(contextFrame("s1").budget).toBe(131000);
    expect(contextFrame("s1").window).toBe(262000);
    expect(contextFrame("s1").estimated).toBe(32000);
    expect(contextFrame("s1").pressure).toBeCloseTo(42000 / 131000, 5);

    resolveInvoke();
    await sendPromise;
  });

  it("steady-growth frames never refetch", async () => {
    const paths = mockGateway(refreshedContext);
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    emitActivity({ type: "context_pressure", pressure: 0.5, estimated_tokens: 100000, budget_tokens: 131000, window_tokens: 262000 });
    emitActivity({ type: "context_pressure", pressure: 0.55, estimated_tokens: 110000, budget_tokens: 131000, window_tokens: 262000 });
    emitActivity({ type: "context_pressure", pressure: 0.6, estimated_tokens: 120000, budget_tokens: 131000, window_tokens: 262000 });
    // Let any (wrongly) scheduled refetch settle.
    await new Promise((r) => setTimeout(r, 20));
    expect(paths.filter((p) => p?.includes("/context"))).toEqual([]);
    expect(contextFrame("s1").tokens).toBe(120000);

    resolveInvoke();
    await sendPromise;
  });

  it("a garbage /context body keeps the current frame", async () => {
    mockGateway({ unexpected: true });
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    emitActivity({ type: "context_pressure", pressure: 0.76, estimated_tokens: 100000, budget_tokens: 131000, window_tokens: 262000 });
    emitActivity({ type: "context_pressure", pressure: 0.31, estimated_tokens: 40000, budget_tokens: 131000, window_tokens: 262000 });
    await new Promise((r) => setTimeout(r, 20));
    // The drop was detected, but the refetch found no usable totals — the
    // pre-refresh frame survives (zeros must never blank the meter).
    expect(contextFrame("s1").tokens).toBe(40000);
    expect(contextFrame("s1").budget).toBe(131000);

    resolveInvoke();
    await sendPromise;
  });

  it("the post-run total lands even after the stream is torn down", async () => {
    // The regression this store exists for: the finalizer's read resolved
    // after `clearStream` removed the run's streaming object, and the fresh
    // total had nowhere to go — so the badge rested on the last boundary
    // frame forever, disagreeing with the panel's 5s poll.
    const paths = mockGateway(refreshedContext);
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Hi");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());

    emitActivity({ type: "context_pressure", pressure: 0.99, estimated_tokens: 130000, budget_tokens: 131000, window_tokens: 262000 });
    emitActivity({ type: "run_completed", status: "completed", content: "done", reasoning: null, error: null });
    resolveInvoke();
    await sendPromise;
    // The finalize-time refresh (the run ended red; the ring must not rest at
    // its last boundary frame) — one /context call, no drop needed to earn it.
    await vi.waitFor(() =>
      expect(paths.filter((p) => p?.includes("/sessions/s1/context"))).toHaveLength(1),
    );
    // …and it landed on the session-scoped frame, not on a dead stream.
    await vi.waitFor(() => expect(contextFrame("s1")?.tokens).toBe(42000));
  });
});
