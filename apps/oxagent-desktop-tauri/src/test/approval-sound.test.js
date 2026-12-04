// The approval ask chime (F-DEL-1): an approval request is the one moment the
// operator must walk back to the window for, and it was the only moment in the
// app with no acknowledgment at all. The reducer asks for the chime on a LIVE
// `approval_requested` and stays silent for a replayed one — a re-attach
// (`?since_seq=0`) redelivers a run's persisted history, so an approval that
// has been sitting since the page died must not knock as if it just arrived.
// Coalescing (a question tool's N-question batch is one knock) lives inside
// sounds.js and is pinned in sounds.test.js; here the module is mocked so the
// call itself is assertable.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { state, invokeMock } from "./_harness.js";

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

function emitActivity(activity, sequence = nextSequence++) {
  channel?.onmessage?.({
    type: "activity",
    payload: { sequence, session_id: "s1", run_id: "r1", activity },
  });
}

function approval(overrides = {}) {
  return {
    type: "approval_requested",
    approval_id: "a1",
    tool_call_id: "c1",
    tool_name: "process_exec",
    preview: "cargo check",
    ...overrides,
  };
}

beforeEach(() => {
  soundMocks.playApprovalSound.mockClear();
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
  channel = null;
  resolveInvoke = null;
  nextSequence = 1;
});

// The send promise is handed back inside an object, not as the return value:
// an async function's returned promise is awaited by the caller, which would
// deadlock on the stream that only resolves once the test calls the mock.
async function startRun() {
  const { streamSend } = await import("../state/streaming.js");
  const sendPromise = streamSend("do the thing");
  await vi.waitFor(() => expect(channel).toBeDefined());
  return { sendPromise };
}

describe("the approval ask chime", () => {
  it("asks for the chime when a run parks on an approval", async () => {
    const { sendPromise } = await startRun();
    emitActivity(approval());
    expect(soundMocks.playApprovalSound).toHaveBeenCalledTimes(1);
    resolveInvoke();
    await sendPromise;
  });

  it("stays silent for a replayed approval recovered on re-attach", async () => {
    const { sendPromise } = await startRun();
    emitActivity(approval({ approval_id: "a1", replayed: true }));
    expect(soundMocks.playApprovalSound).not.toHaveBeenCalled();
    // The card still renders — the operator still has something to decide.
    expect(state.streaming.pendingApprovals).toHaveLength(1);
    resolveInvoke();
    await sendPromise;
  });

  it("sounds once per approval so sounds.js coalesces the batch", async () => {
    const { sendPromise } = await startRun();
    // A question tool's N-question ask: one activity per question, one burst.
    emitActivity(approval({ approval_id: "q1", tool_name: "question", reason: "q1" }), 2);
    emitActivity(approval({ approval_id: "q2", tool_name: "question", reason: "q2" }), 3);
    emitActivity(approval({ approval_id: "q3", tool_name: "question", reason: "q3" }), 4);
    expect(soundMocks.playApprovalSound).toHaveBeenCalledTimes(3);
    expect(state.streaming.pendingApprovals).toHaveLength(3);
    resolveInvoke();
    await sendPromise;
  });

  it("does not double-knock when the same approval id is re-emitted", async () => {
    const { sendPromise } = await startRun();
    emitActivity(approval(), 2);
    emitActivity(approval(), 3);
    // The card is deduped, so the second delivery is a repeat frame — the
    // throttle in sounds.js collapses it into the burst that is already
    // sounding, which is the audible behavior.
    expect(state.streaming.pendingApprovals).toHaveLength(1);
    expect(soundMocks.playApprovalSound).toHaveBeenCalledTimes(2);
    resolveInvoke();
    await sendPromise;
  });

  it("never sounds on the resolve — the moment it asked for is over", async () => {
    const { sendPromise } = await startRun();
    emitActivity(approval(), 2);
    soundMocks.playApprovalSound.mockClear();
    emitActivity({ type: "approval_resolved", approval_id: "a1", decision: "approved" }, 3);
    expect(soundMocks.playApprovalSound).not.toHaveBeenCalled();
    resolveInvoke();
    await sendPromise;
  });
});

// The approval's OS banner (F-DEL-34): the chime is audio and the phone push
// needs a paired phone, so a backgrounded desktop window had no durable
// channel for the one moment the run stops on the operator. The banner
// mirrors the completion path: thread-named copy, toast always lands, mute
// gates only the OS notification, `silent: true` keeps the chime the one
// sound, and a burst of asks coalesces on the chime's own window.
describe("the approval's OS banner", () => {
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
    state.muted = false;
  });
  afterEach(() => vi.unstubAllGlobals());
  const lastToast = () => state.toasts[state.toasts.length - 1];

  it("does not banner while the operator is looking at the thread", async () => {
    // Visible window + viewed thread: the floater already says it.
    const { sendPromise } = await startRun();
    emitActivity(approval());
    expect(instances).toHaveLength(0);
    expect(state.toasts).toHaveLength(0);
    resolveInvoke();
    await sendPromise;
  });

  it("banners a hidden window with the thread in both surfaces", async () => {
    Object.defineProperty(document, "hidden", { configurable: true, get: () => true });
    try {
      const { sendPromise } = await startRun();
      emitActivity(approval());
      expect(instances).toHaveLength(1);
      expect(instances[0].title).toBe("Approval needed — Test");
      expect(instances[0].options.silent).toBe(true);
      expect(lastToast().message).toBe("Test: the agent is waiting on you.");
      expect(lastToast().type).toBe("info");
      resolveInvoke();
      await sendPromise;
    } finally {
      delete document.hidden;
    }
  });

  it("mutes the OS notification but still lands the toast — the mute contract", async () => {
    Object.defineProperty(document, "hidden", { configurable: true, get: () => true });
    const { applyMute } = await import("../state.js");
    applyMute(true);
    try {
      const { sendPromise } = await startRun();
      emitActivity(approval());
      expect(instances).toHaveLength(0);
      expect(lastToast().message).toBe("Test: the agent is waiting on you.");
      resolveInvoke();
      await sendPromise;
    } finally {
      applyMute(false);
      delete document.hidden;
    }
  });

  it("a burst of asks is one banner, and the next window lands again", async () => {
    Object.defineProperty(document, "hidden", { configurable: true, get: () => true });
    // The banner clock is module state, stamped by whichever banner test ran
    // before this one at real time — start past that stamp so the window
    // arithmetic here is the contract under test, not wall-clock luck.
    const t0 = Date.now() + 10_000;
    const nowSpy = vi.spyOn(Date, "now").mockImplementation(() => t0);
    try {
      const { sendPromise } = await startRun();
      emitActivity(approval({ approval_id: "q1", tool_name: "question", reason: "q1" }), 2);
      nowSpy.mockImplementation(() => t0 + 1_000); // inside the 4s window
      emitActivity(approval({ approval_id: "q2", tool_name: "question", reason: "q2" }), 3);
      emitActivity(approval({ approval_id: "q3", tool_name: "question", reason: "q3" }), 4);
      nowSpy.mockImplementation(() => t0 + 5_000); // window elapsed
      emitActivity(approval({ approval_id: "q4", tool_name: "question", reason: "q4" }), 5);
      expect(instances).toHaveLength(2);
      expect(state.streaming.pendingApprovals).toHaveLength(4);
      resolveInvoke();
      await sendPromise;
    } finally {
      nowSpy.mockRestore();
      delete document.hidden;
    }
  });

  it("never banners a replayed approval — a recovered ask is not news", async () => {
    Object.defineProperty(document, "hidden", { configurable: true, get: () => true });
    try {
      const { sendPromise } = await startRun();
      emitActivity(approval({ replayed: true }));
      expect(instances).toHaveLength(0);
      expect(state.toasts).toHaveLength(0);
      expect(state.streaming.pendingApprovals).toHaveLength(1);
      resolveInvoke();
      await sendPromise;
    } finally {
      delete document.hidden;
    }
  });

  it("coalesces on the chime's own window — one clock, two surfaces", () => {
    // The constant cannot be imported from sounds.js (several suites mock
    // that module wholesale), so the two values are pinned against each
    // other's SOURCE: drift in either direction fails here.
    const soundsSrc = readFileSync(join(import.meta.dirname, "../state/sounds.js"), "utf8");
    const streamingSrc = readFileSync(join(import.meta.dirname, "../state/streaming.js"), "utf8");
    const chime = /APPROVAL_CHIME_MIN_INTERVAL_MS = (\d[\d_]*);/.exec(soundsSrc)?.[1];
    const banner = /APPROVAL_BANNER_COALESCE_MS = (\d[\d_]*);/.exec(streamingSrc)?.[1];
    expect(chime, "sounds.js declares the chime window").toBeDefined();
    expect(banner).toBe(chime);
  });
});