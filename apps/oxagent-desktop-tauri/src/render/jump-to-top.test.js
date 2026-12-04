// Contract tests for the transcript's ↑ control and bounded head window.
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { invokeMock, state, chat } from "../test/_harness.js";
import { setChatRenderCallback } from "../state/render-scheduling.js";
import { renderChat, jumpToTop, pinTranscriptToBottom, loadHistoryGap } from "./chat.js";

const row = (id) => ({ id, role: "user", content: `m${id - 1}`, timestamp: "2026-08-01T00:00:00Z" });
function mockGateway(transcript) {
  invokeMock.mockReset();
  invokeMock.mockImplementation((cmd, args) => {
    if (cmd !== "gateway_request") return Promise.resolve(null);
    const raw = String(args?.path || "");
    if (!raw.includes("/history")) return Promise.resolve({ status: 200, body: "{}" });
    const params = new URLSearchParams(raw.split("?")[1] || "");
    const limit = Number.parseInt(params.get("limit") || "", 10);
    const before = Number.parseInt(params.get("before_id") || "", 10);
    const after = Number.parseInt(params.get("after_id") || "", 10);
    const all = Number.isInteger(before) ? transcript.filter((m) => m.id < before)
      : Number.isInteger(after) ? transcript.filter((m) => m.id > after) : transcript;
    const oldest = params.get("oldest_first") === "true";
    const history = Number.isInteger(limit) ? oldest ? all.slice(0, limit) : all.slice(-limit) : all;
    const offset = oldest ? Math.max(0, transcript.length - history.length - (Number.isInteger(after) ? after : 0)) : all.length - history.length;
    return Promise.resolve({ status: 200, body: JSON.stringify({ history, history_offset: offset, history_total: transcript.length }) });
  });
}
beforeEach(() => {
  state.selectedSessionId = "s1";
  state.history = [row(100), row(101)];
  state.historyOffset = 98;
  state.historyTotal = 100;
  state.historyWindowSide = "tail";
  state.streaming = null;
});
afterEach(() => setChatRenderCallback(null));

describe("jump-to-top", () => {
  it("replaces the tail with only the first 40 messages and displays the gap", async () => {
    const transcript = Array.from({ length: 500 }, (_, i) => row(i + 1));
    mockGateway(transcript);
    await jumpToTop();
    expect(state.history).toHaveLength(40);
    expect(state.history[0].id).toBe(1);
    expect(state.historyOffset).toBe(460);
    expect(state.historyWindowSide).toBe("head");
    renderChat();
    const gap = chat.querySelector(".transcript-history-gap");
    expect(gap?.tagName).toBe("BUTTON");
    expect(gap?.getAttribute("data-action")).toBe("load-history-gap");
    expect(gap?.textContent).toContain("Load 100 later messages");
    expect(gap?.textContent).toContain("460 not loaded");
  });

  it("loads a 100-message batch below the head window instead of dead-ending", async () => {
    const transcript = Array.from({ length: 500 }, (_, i) => row(i + 1));
    mockGateway(transcript);
    await jumpToTop();
    expect(state.history).toHaveLength(40);
    await loadHistoryGap();
    expect(state.history).toHaveLength(140);
    expect(state.history.at(-1).id).toBe(140);
    expect(state.historyOffset).toBe(360);
    expect(state.historyWindowSide).toBe("head");
    renderChat();
    expect(chat.querySelector(".transcript-history-gap")?.textContent).toContain("360 not loaded");
  });

  it("jump-to-latest from a head window swaps in the tail in ONE bounded fetch", async () => {
    const transcript = Array.from({ length: 500 }, (_, i) => row(i + 1));
    const calls = [];
    invokeMock.mockReset();
    invokeMock.mockImplementation((cmd, args) => {
      if (cmd !== "gateway_request") return Promise.resolve(null);
      const raw = String(args?.path || "");
      if (!raw.includes("/history")) return Promise.resolve({ status: 200, body: "{}" });
      calls.push(raw);
      const params = new URLSearchParams(raw.split("?")[1] || "");
      const limit = Number.parseInt(params.get("limit") || "", 10);
      const history = Number.isInteger(limit) ? transcript.slice(-limit) : transcript;
      return Promise.resolve({
        status: 200,
        body: JSON.stringify({ history, history_offset: transcript.length - history.length, history_total: transcript.length }),
      });
    });
    state.history = transcript.slice(0, 40);
    state.historyOffset = 460;
    state.historyTotal = 500;
    state.historyWindowSide = "head";
    await pinTranscriptToBottom();
    expect(calls).toHaveLength(1);
    expect(calls[0]).toContain("limit=40");
    expect(calls[0]).not.toContain("oldest_first");
    expect(state.historyWindowSide).toBe("tail");
    expect(state.history).toHaveLength(40);
    expect(state.history.at(-1).id).toBe(500);
    expect(state.historyOffset).toBe(460);
    renderChat();
    const gap = chat.querySelector(".transcript-history-gap");
    expect(gap?.textContent).toContain("Load 100 earlier messages");
    expect(gap?.textContent).toContain("460 not loaded");
  });
});
