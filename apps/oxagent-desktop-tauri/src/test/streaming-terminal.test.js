// Terminal-frame semantics (the "random sounds / ghost thinking" fix): one
// run_completed per stream, replayed catch-up terminals stay silent, and the
// viewed session's active-run mirror clears on terminal so the re-attach loop
// cannot spin. Sounds are module-mocked so the chime counts are assertable.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state, invokeMock } from "./_harness.js";
import { threadJustSettled, clearRunSettledForTest } from "../state/run-settled.js";

const soundMocks = vi.hoisted(() => ({
  playRunSound: vi.fn(),
  playRetryBlip: vi.fn(),
  playApprovalSound: vi.fn(),
  primeAudioContext: vi.fn(),
}));
vi.mock("../state/sounds.js", () => soundMocks);

let channel = null;
let resolveInvoke = null;
let nextSequence = 1;

beforeEach(() => {
  soundMocks.playRunSound.mockClear();
  soundMocks.playRetryBlip.mockClear();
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
  state.lastUserMessageBySession = {};
  state.selectedSessionId = "s1";
  state.error = null;
  state.sessions = [{ session_id: "s1", title: "Test", message_count: 0 }];
  state.history = [];
  state.drafts = {};
  state.attachments = [];
  state.messageQueue = {};
  state.oxloop = null;
  channel = null;
  resolveInvoke = null;
  nextSequence = 1;
});

function emitActivity(activity, sequence = nextSequence++) {
  channel?.onmessage?.({
    type: "activity",
    payload: { sequence, session_id: "s1", run_id: "r1", activity },
  });
}

// The oxloop events subscription's synthesized terminal: no `sequence` (the
// shell maps the bus frame's status/error/replayed only), so the reducer's
// frame-level dedup cannot drop it — the latch must.
function emitSyntheticTerminal(activity) {
  channel?.onmessage?.({
    type: "activity",
    payload: { session_id: "s1", run_id: "r1", activity },
  });
}

// A raw oxloop.* gate frame — no activity variant, so it folds through the
// nudge-frame path (where the retry blip hooks).
function emitRawFrame(frame) {
  channel?.onmessage?.({
    type: "activity",
    payload: { session_id: "s1", run_id: "r1", ...frame },
  });
}

describe("run_completed terminal semantics", () => {
  it("chimes exactly once when both stream paths deliver the terminal", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Test");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    emitActivity({ type: "content_delta", delta: "ok", accumulated: "ok" });
    emitActivity({ type: "run_completed", status: "completed", content: "ok", reasoning: null, error: null }, 2);
    emitSyntheticTerminal({ type: "run_completed", status: "completed", content: "ok", error: null });
    expect(state.streaming.status).toBe("done");
    expect(soundMocks.playRunSound).toHaveBeenCalledTimes(1);
    expect(soundMocks.playRunSound).toHaveBeenCalledWith("completed");
    resolveInvoke();
    await sendPromise;
  });

  it("does not chime or toast for a replayed catch-up terminal", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Test");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    emitSyntheticTerminal({ type: "run_completed", status: "completed", content: "late", error: null, replayed: true });
    // The catch-up still finalizes: the adopted bubble settles.
    expect(state.streaming.status).toBe("done");
    expect(soundMocks.playRunSound).not.toHaveBeenCalled();
    resolveInvoke();
    await sendPromise;
  });

  it("sounds the error tone for a witnessed error terminal, once", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Test");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    try {
      emitActivity({ type: "run_completed", status: "llm_error", content: "", reasoning: null, error: "rate limited" });
      emitSyntheticTerminal({ type: "run_completed", status: "llm_error", content: "", error: "rate limited" });
      expect(state.streaming.status).toBe("error");
      expect(soundMocks.playRunSound).toHaveBeenCalledTimes(1);
      expect(soundMocks.playRunSound).toHaveBeenCalledWith("llm_error");
    } finally {
      resolveInvoke();
      await sendPromise;
    }
  });

  it("a retry-class oxloop frame pops the blip; routine frames do not", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Test");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    try {
      emitRawFrame({ name: "oxloop.iteration.started", iteration: 2, message: "turn" });
      emitRawFrame({ name: "oxloop.empty_response.retry", iteration: 2, message: "Retrying" });
      emitRawFrame({ name: "oxloop.llm.retry", iteration: 3, message: "backoff" });
      emitRawFrame({ name: "oxloop.recovery", iteration: 3, message: "decode" });
      emitRawFrame({ name: "oxloop.provider_unhealthy", iteration: 4, message: "class" });
      emitRawFrame({ name: "oxloop.context.pressure", iteration: 4, message: "amber" });
      expect(soundMocks.playRetryBlip).toHaveBeenCalledTimes(4);
    } finally {
      resolveInvoke();
      await sendPromise;
    }
  });

  it("a REPLAYED retry frame counts, but does not sound", async () => {
    // `attachActiveRun` re-attaches with `?since_seq=0`, so the gateway
    // replays a run's persisted oxloop history marked `replayed: true`. Those
    // retries already happened and healed — sounding one now is an alarm about
    // the past. The nudge COUNT still wants the history.
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Test");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    try {
      channel?.onmessage?.({
        type: "activity",
        payload: {
          session_id: "s1",
          run_id: "r1",
          seq: 7,
          replayed: true,
          event: { name: "oxloop.llm.retry", iteration: 2, message: "backoff" },
        },
      });
      expect(soundMocks.playRetryBlip).not.toHaveBeenCalled();
      expect(state.streaming.nudges["oxloop.llm.retry"].count).toBe(1);
    } finally {
      resolveInvoke();
      await sendPromise;
    }
  });

  it("the completion notification carries silent — the OS never adds its own sound", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const instances = [];
    class MockNotification {
      constructor(title, options) {
        this.title = title;
        this.options = options;
        instances.push(this);
      }
    }
    MockNotification.permission = "granted";
    vi.stubGlobal("Notification", MockNotification);
    Object.defineProperty(document, "hidden", { configurable: true, get: () => true });
    try {
      const sendPromise = streamSend("Test");
      await vi.waitFor(() => expect(channel).not.toBeUndefined());
      emitActivity({ type: "run_completed", status: "completed", content: "ok", reasoning: null, error: null });
      expect(instances).toHaveLength(1);
      expect(instances[0].options.silent).toBe(true);
      resolveInvoke();
      await sendPromise;
    } finally {
      delete document.hidden;
      vi.unstubAllGlobals();
    }
  });

  it("a muted run raises no OS notification — the banner is what mute kills", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const instances = [];
    class MockNotification {
      constructor(title, options) {
        this.title = title;
        this.options = options;
        instances.push(this);
      }
    }
    MockNotification.permission = "granted";
    vi.stubGlobal("Notification", MockNotification);
    Object.defineProperty(document, "hidden", { configurable: true, get: () => true });
    const { state: liveState, applyMute } = await import("../state.js");
    applyMute(true);
    try {
      const sendPromise = streamSend("Test");
      await vi.waitFor(() => expect(channel).not.toBeUndefined());
      emitActivity({ type: "run_completed", status: "completed", content: "ok", reasoning: null, error: null });
      expect(instances).toHaveLength(0);
      // The run still finished — muting is never a failure state.
      expect(liveState.streaming.status).toBe("done");
      resolveInvoke();
      await sendPromise;
    } finally {
      applyMute(false);
      delete document.hidden;
      vi.unstubAllGlobals();
    }
  });

  it("clears the viewed session's active-run mirror on terminal", async () => {
    const { streamSend } = await import("../state/streaming.js");
    state.oxloop = { run_id: "r1", session_id: "s1" };
    const sendPromise = streamSend("Test");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    emitActivity({ type: "run_completed", status: "completed", content: "ok", reasoning: null, error: null });
    expect(state.oxloop).toBeNull();
    resolveInvoke();
    await sendPromise;
  });

  it("does not clear the viewed mirror when a background thread's run ends", async () => {
    const { streamSend } = await import("../state/streaming.js");
    state.oxloop = { run_id: "viewed", session_id: "s1" };
    // Send on s2 while viewing s1: the mirror belongs to the viewed thread.
    const sendPromise = streamSend("Test", [], { sessionId: "s2" });
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    emitActivity({ type: "run_completed", status: "completed", content: "ok", reasoning: null, error: null });
    expect(state.oxloop).toEqual({ run_id: "viewed", session_id: "s1" });
    resolveInvoke();
    await sendPromise;
  });
});

// The completion banner's copy and severity (F-DEL-33): mute's second named
// thing. The moment exists for background threads, so the copy names the
// thread; every terminal reaching the banner that isn't "completed" is a
// failure, so its toast reads as one beside the error tone.
describe("the completion banner names its thread and matches its severity", () => {
  let instances = null;
  class MockNotification {
    constructor(title, options) {
      this.title = title;
      this.options = options;
      instances.push(this);
    }
  }

  beforeEach(() => {
    instances = [];
    MockNotification.permission = "granted";
    vi.stubGlobal("Notification", MockNotification);
    state.toasts = [];
  });
  afterEach(() => vi.unstubAllGlobals());
  const lastToast = () => state.toasts[state.toasts.length - 1];

  it("a viewed run's banner carries the thread in both title and body", async () => {
    const { streamSend } = await import("../state/streaming.js");
    Object.defineProperty(document, "hidden", { configurable: true, get: () => true });
    try {
      const sendPromise = streamSend("Test");
      await vi.waitFor(() => expect(channel).not.toBeUndefined());
      emitActivity({ type: "run_completed", status: "completed", content: "ok", reasoning: null, error: null });
      expect(lastToast().message).toBe("Test: the agent finished its task.");
      expect(lastToast().type).toBe("good");
      expect(instances[0].title).toBe("OxAgent run complete — Test");
      resolveInvoke();
      await sendPromise;
    } finally {
      delete document.hidden;
    }
  });

  it("a background thread's completion names itself without hiding the window", async () => {
    // The whole reason the banner exists is a thread the operator isn't
    // watching — two parallel runs must not raise identical heads-ups.
    const { streamSend } = await import("../state/streaming.js");
    state.sessions.push({ session_id: "s2", title: "Other thread", message_count: 0 });
    const sendPromise = streamSend("Test", [], { sessionId: "s2" });
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    emitActivity({ type: "run_completed", status: "completed", content: "ok", reasoning: null, error: null });
    expect(lastToast().message).toBe("Other thread: the agent finished its task.");
    expect(lastToast().type).toBe("good");
    expect(instances[0].title).toBe("OxAgent run complete — Other thread");
    resolveInvoke();
    await sendPromise;
  });

  it("a witnessed failure reads as a failure and names the moment's status", async () => {
    const { streamSend } = await import("../state/streaming.js");
    Object.defineProperty(document, "hidden", { configurable: true, get: () => true });
    try {
      const sendPromise = streamSend("Test");
      await vi.waitFor(() => expect(channel).not.toBeUndefined());
      emitActivity({ type: "run_completed", status: "llm_error", content: "", reasoning: null, error: "rate limited" });
      expect(lastToast().type).toBe("bad");
      expect(lastToast().message).toBe("Test: the run ended (llm_error).");
      expect(instances[0].title).toBe("OxAgent run ended — Test");
      resolveInvoke();
      await sendPromise;
    } finally {
      delete document.hidden;
    }
  });

  it("an untitled thread keeps the generic copy — never a bare uuid", async () => {
    const { streamSend } = await import("../state/streaming.js");
    state.sessions = [{ session_id: "s1", title: "", message_count: 0 }];
    Object.defineProperty(document, "hidden", { configurable: true, get: () => true });
    try {
      const sendPromise = streamSend("Test");
      await vi.waitFor(() => expect(channel).not.toBeUndefined());
      emitActivity({ type: "run_completed", status: "completed", content: "ok", reasoning: null, error: null });
      expect(lastToast().message).toBe("The agent finished its task.");
      expect(instances[0].title).toBe("OxAgent run complete");
      resolveInvoke();
      await sendPromise;
    } finally {
      delete document.hidden;
    }
  });
});

// The rail's completion settle (F-DEL-2) — the WIRING, not the module. The
// module and the row renderer each have their own tests; this pins the one
// thing neither can: that a run terminal actually reaches the settle, on the
// chime's exact rule.
describe("the rail settle is wired to the terminal", () => {
  beforeEach(() => clearRunSettledForTest());
  afterEach(() => clearRunSettledForTest());

  it("settles the thread whose run the operator watched end", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Test");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    emitActivity({ type: "content_delta", delta: "ok", accumulated: "ok" });
    emitActivity({ type: "run_completed", status: "completed", content: "ok", reasoning: null, error: null }, 2);
    expect(threadJustSettled("s1")).toBe(true);
    resolveInvoke();
    await sendPromise;
  });

  it("settles a witnessed failure too — the run stopped either way", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Test");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    emitActivity({ type: "run_completed", status: "llm_error", content: "", reasoning: null, error: "rate limited" });
    expect(threadJustSettled("s1")).toBe(true);
    resolveInvoke();
    await sendPromise;
  });

  it("does not settle a replayed catch-up terminal — it is not news", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Test");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    emitSyntheticTerminal({ type: "run_completed", status: "completed", content: "late", error: null, replayed: true });
    expect(threadJustSettled("s1")).toBe(false);
    resolveInvoke();
    await sendPromise;
  });

  it("does not settle an operator-initiated stop — they just clicked it", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Test");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    emitActivity({ type: "run_completed", status: "cancelled", content: "stopped", reasoning: null, error: null });
    expect(threadJustSettled("s1")).toBe(false);
    resolveInvoke();
    await sendPromise;
  });
});

describe("model picker failover mirror (oxloop.agent.failover)", () => {
  it("sets the serving mirror on a failover frame and clears it on the next run start", async () => {
    state.servingAgent = {};
    const { streamSend } = await import("../state/streaming.js");
    const sendPromise = streamSend("Test");
    await vi.waitFor(() => expect(channel).not.toBeUndefined());
    emitRawFrame({ name: "oxloop.started" });
    expect(state.servingAgent.s1).toBeUndefined();
    emitRawFrame({
      name: "oxloop.agent.failover",
      payload: { requested_agent: "longcat", selected_agent: "ling" },
    });
    expect(state.servingAgent.s1).toEqual({
      requested_agent: "longcat",
      selected_agent: "ling",
    });
    // A fresh run with no failover frame leaves no stale marker.
    emitRawFrame({ name: "oxloop.started" });
    expect(state.servingAgent.s1).toBeUndefined();
    resolveInvoke();
    await sendPromise;
  });
});
