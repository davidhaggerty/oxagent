// F10 regression: a send that fails before the gateway accepts it (invoke
// rejects — gateway down, transport dead) must put the user's message back
// into the composer draft. The draft is cleared optimistically before the
// await, so without the restore the message was silently swallowed.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock } from "./_harness.js";

beforeEach(() => {
  invokeMock.mockReset();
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
  localStorage.removeItem("oxagent.drafts");
});

describe("streamSend failure restores the draft", () => {
  it("restores the message + attachments when the transport dies with nothing streamed", async () => {
    const { streamSend } = await import("../state/streaming.js");
    invokeMock.mockImplementation((cmd) => {
      if (cmd === "stream_agent_activity") return Promise.reject(new Error("connection refused"));
      return Promise.resolve("{}");
    });

    await streamSend("precious message", ["/ws/notes.txt"]);

    expect(state.drafts.s1).toBe("precious message");
    expect(state.attachments).toEqual(["/ws/notes.txt"]);
    expect(JSON.parse(localStorage.getItem("oxagent.drafts")).s1).toBe("precious message");
  });

  it("does not restore when the gateway already streamed content", async () => {
    const { streamSend } = await import("../state/streaming.js");
    let captured = null;
    let rejectInvoke = null;
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "stream_agent_activity") {
        captured = opts?.onEvent;
        return new Promise((_, reject) => { rejectInvoke = reject; });
      }
      return Promise.resolve("{}");
    });
    const sendPromise = streamSend("partial turn");
    // streamSend calls invoke synchronously (the session already exists), so
    // the channel is set now — emit a delta BEFORE the rejection microtask.
    captured.onmessage({
      type: "activity",
      payload: { sequence: 0, session_id: "s1", run_id: "r1", activity: { type: "content_delta", delta: "half", accumulated: "half" } },
    });
    rejectInvoke(new Error("mid-stream death"));
    await sendPromise;

    // A partially-answered exchange exists in the transcript; re-stuffing the
    // whole message into the draft would invite a duplicate send.
    expect(state.drafts.s1 ?? "").toBe("");
  });

  it("does not clobber a replacement the user already started typing", async () => {
    const { streamSend } = await import("../state/streaming.js");
    let rejectInvoke = null;
    invokeMock.mockImplementation((cmd) => {
      if (cmd === "stream_agent_activity") {
        return new Promise((_, reject) => { rejectInvoke = reject; });
      }
      return Promise.resolve("{}");
    });
    const sendPromise = streamSend("lost words");
    // The user re-types while the send is still in flight (nothing streamed).
    await vi.waitFor(() => expect(state.sendingSessions).toContain("s1"));
    state.drafts.s1 = "replacement text";
    rejectInvoke(new Error("gateway down"));
    await sendPromise;

    expect(state.drafts.s1).toBe("replacement text");
  });

  it("does not restore after an ACCEPTED run failed", async () => {
    // The gateway accepted the run (activities arrived → lastSequence set) and
    // the run failed mid-flight at the provider. The message is already in the
    // transcript; re-stuffing it invites a duplicate send concatenated onto
    // the operator's next input ("…blow up/status" went out as one row).
    const { streamSend } = await import("../state/streaming.js");
    let captured = null;
    let rejectInvoke = null;
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "stream_agent_activity") {
        captured = opts?.onEvent;
        return new Promise((_, reject) => { rejectInvoke = reject; });
      }
      return Promise.resolve("{}");
    });
    const sendPromise = streamSend("error please: blow up");
    await vi.waitFor(() => expect(captured).not.toBeNull());
    // Run accepted: run_started activity lands (its sequence marks acceptance)…
    captured.onmessage({
      type: "activity",
      payload: { sequence: 3, session_id: "s1", run_id: "r9", activity: { type: "run_started" } },
    });
    // …then the run fails mid-flight at the provider; the invoke settles after.
    captured.onmessage({ type: "error", message: "Agent error: All configured providers failed", category: "server" });
    rejectInvoke(new Error("stream closed"));
    await sendPromise;

    expect(state.drafts.s1 ?? "").toBe("");
  });
});
