// Transcript windowing: the tail opens quickly, while jumping to top swaps in
// a bounded head window and pages forward only as the reader approaches its end.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { invokeMock, state } from "./_harness.js";
import { setChatRenderCallback } from "../state/render-scheduling.js";

const tick = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const row = (id) => ({ id, role: "user", content: `m${id - 1}`, timestamp: "2026-08-01T00:00:00Z" });

function mockGateway(transcript) {
  invokeMock.mockReset();
  invokeMock.mockImplementation((cmd, args) => {
    if (cmd !== "gateway_request") return Promise.resolve(null);
    const raw = String(args?.path || "");
    const params = new URLSearchParams(raw.split("?")[1] || "");
    if (!raw.includes("/history")) return Promise.resolve({ status: 200, body: "{}" });
    const limit = Number.parseInt(params.get("limit") || "", 10);
    const before = Number.parseInt(params.get("before_id") || "", 10);
    const after = Number.parseInt(params.get("after_id") || "", 10);
    const all = Number.isInteger(before) ? transcript.filter((m) => m.id < before)
      : Number.isInteger(after) ? transcript.filter((m) => m.id > after) : transcript;
    const oldest = params.get("oldest_first") === "true";
    const history = Number.isInteger(limit) ? oldest ? all.slice(0, limit) : all.slice(-limit) : all;
    const offset = Number.isInteger(before) ? all.length - history.length
      : oldest && Number.isInteger(after) ? Math.max(0, transcript.length - all.length - history.length)
        : all.length - history.length;
    return Promise.resolve({ status: 200, body: JSON.stringify({ history, history_offset: offset, history_total: transcript.length, message_count: history.length }) });
  });
}

beforeEach(() => {
  state.selectedSessionId = "s1";
  state.streaming = null;
  state.history = [];
  state.historyOffset = 0;
  state.historyTotal = null;
  state.historyWindowSide = "tail";
});
afterEach(() => setChatRenderCallback(null));

describe("history head window", () => {
  it("loads only the oldest 40 on Jump to top and keeps absolute indices", async () => {
    const transcript = Array.from({ length: 900 }, (_, i) => row(i + 1));
    mockGateway(transcript);
    const { jumpToTop, renderChat } = await import("../render/chat.js");
    await jumpToTop();
    expect(state.history).toHaveLength(40);
    expect(state.history[0].id).toBe(1);
    expect(state.historyOffset).toBe(860);
    expect(state.historyWindowSide).toBe("head");
    renderChat();
    const { chat } = await import("../state.js");
    const gap = chat.querySelector(".transcript-history-gap");
    expect(gap?.getAttribute("data-action")).toBe("load-history-gap");
    expect(gap?.textContent).toContain("Load 100 later messages");
    expect(gap?.textContent).toContain("860 not loaded");
    expect(Number(chat.querySelector("[data-message-index]").dataset.messageIndex)).toBe(860);
  });

  it("pages forward while scrolling down and preserves the tail window boundary", async () => {
    const transcript = Array.from({ length: 100 }, (_, i) => row(i + 1));
    mockGateway(transcript);
    const { jumpToTop } = await import("../render/chat.js");
    const { requestNewerHistory } = await import("../api.js");
    await jumpToTop();
    await requestNewerHistory();
    expect(state.history.map((m) => m.id)).toEqual(Array.from({ length: 80 }, (_, i) => i + 1));
    expect(state.historyOffset).toBe(20);
    await requestNewerHistory();
    expect(state.history.map((m) => m.id)).toEqual(transcript.map((m) => m.id));
    expect(state.historyOffset).toBe(0);
    expect(state.historyWindowSide).toBe("tail");
  });
});

describe("older-history prepends", () => {
  it("arms the prepend seam so the next transcript paint can hold the reading position", async () => {
    const transcript = Array.from({ length: 100 }, (_, i) => row(i + 1));
    mockGateway(transcript);
    state.pendingHistoryPrepend = false;
    const { loadSession, requestOlderHistory } = await import("../api.js");
    await loadSession({ skeleton: false });
    expect(state.history).toHaveLength(40);
    expect(state.pendingHistoryPrepend).toBeFalsy();
    await requestOlderHistory();
    expect(state.history).toHaveLength(80);
    expect(state.history[0].id).toBe(21);
    expect(state.pendingHistoryPrepend).toBe(true);
  });
});

describe("unloaded-history marker", () => {
  it("loads one 100-message batch above a tail window on a click, no scroll required", async () => {
    const transcript = Array.from({ length: 300 }, (_, i) => row(i + 1));
    mockGateway(transcript);
    state.history = transcript.slice(-40);
    state.historyOffset = 260;
    state.historyTotal = 300;
    state.historyWindowSide = "tail";
    const { renderChat, loadHistoryGap } = await import("../render/chat.js");
    renderChat();
    const { chat } = await import("../state.js");
    const gap = chat.querySelector(".transcript-history-gap");
    expect(gap?.textContent).toContain("Load 100 earlier messages");
    expect(gap?.textContent).toContain("260 not loaded");
    await loadHistoryGap();
    expect(state.history).toHaveLength(140);
    expect(state.history[0].id).toBe(161);
    expect(state.historyOffset).toBe(160);
    expect(state.historyWindowSide).toBe("tail");
  });

  it("names the whole remaining count when it is smaller than one batch, then closes", async () => {
    const transcript = Array.from({ length: 100 }, (_, i) => row(i + 1));
    mockGateway(transcript);
    state.history = transcript.slice(-40);
    state.historyOffset = 60;
    state.historyTotal = 100;
    state.historyWindowSide = "tail";
    const { renderChat, loadHistoryGap } = await import("../render/chat.js");
    renderChat();
    const { chat } = await import("../state.js");
    const gap = chat.querySelector(".transcript-history-gap");
    expect(gap?.textContent).toContain("Load all 60 earlier messages");
    expect(gap?.querySelector(".transcript-history-gap-count")).toBeNull();
    await loadHistoryGap();
    expect(state.history).toHaveLength(100);
    expect(state.history[0].id).toBe(1);
    expect(state.historyOffset).toBe(0);
    expect(state.historyWindowSide).toBe("tail");
    renderChat();
    expect(chat.querySelector(".transcript-history-gap")).toBeNull();
  });
});
