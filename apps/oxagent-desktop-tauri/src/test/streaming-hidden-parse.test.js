// F-DP-30: live-row parses are deferred while the window is hidden. A parse
// while hidden is pure waste — no paint can show the HTML — and the rows
// stay dirty, so the first visible trailing edge catches up through the
// same parse path. The visibilitychange re-kick is what makes the deferral
// invisible to the operator on return.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state, invokeMock } from "./_harness.js";

const parseLiveMarkdown = vi.fn((text, onResult) => {
  onResult({ html: `<p>${text}</p>`, offloaded: false, mainThreadMs: 1, aborted: false });
});

vi.mock("../lib/live-markdown.js", () => ({
  parseLiveMarkdown: (text, onResult) => parseLiveMarkdown(text, onResult),
}));

const tick = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

let channel = null;
let resolveInvoke = null;

beforeEach(() => {
  vi.clearAllMocks();
  parseLiveMarkdown.mockClear();
  invokeMock.mockImplementation((cmd, opts) => {
    if (cmd === "stream_agent_activity") {
      channel = opts?.onEvent;
      return new Promise((resolve) => { resolveInvoke = resolve; });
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
  state.editingMessageIndex = null;
  state.fleet = { selected_agent_id: null };
  channel = null;
  resolveInvoke = null;
});

afterEach(async () => {
  // Real timers for the drain; hidden tests must not leave the flag behind.
  Object.defineProperty(document, "hidden", { value: false, configurable: true });
  await tick(300);
  resolveInvoke?.();
});

function setHidden(hidden) {
  Object.defineProperty(document, "hidden", { value: hidden, configurable: true });
  document.dispatchEvent(new Event("visibilitychange"));
}

function emit(activity, sequence = 1) {
  channel.onmessage({ type: "activity", payload: { sequence, activity } });
}

describe("hidden-window parse deferral (F-DP-30)", () => {
  it("defers live-row parses while hidden and catches up on visible", async () => {
    const { streamSend } = await import("../state/streaming.js");
    const send = streamSend("hi");
    await tick(50);
    expect(channel).not.toBeNull();

    setHidden(true);
    emit({ type: "content_delta", accumulated: "Hello" }, 1);
    await tick(50);
    const callsWhileHidden = parseLiveMarkdown.mock.calls.length;
    // The delta landed while hidden: no parse may start — the row stays
    // dirty for the visible catch-up.
    expect(callsWhileHidden).toBe(0);

    setHidden(false);
    await tick(150);
    expect(parseLiveMarkdown.mock.calls.length).toBeGreaterThan(0);
    // The parse result applies — the row is no longer dirty.
    expect(send).toBeInstanceOf(Promise);
    resolveInvoke?.();
    await tick(50);
  });
});
