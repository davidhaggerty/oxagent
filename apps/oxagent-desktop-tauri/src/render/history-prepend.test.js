// Tests for the scroll-up hydration seam (F-DP-11): a prepended history page
// grows the list ABOVE the viewport, and the app — not the engine, which the
// list disables via overflow-anchor: none — puts the seam block (the oldest
// row the viewport already had) back with one scroll write, synchronously
// around the transcript patch. Geometry is stubbed per element; happy-dom has
// no layout engine.

import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { state, chat } from "../test/_harness.js";
import { renderChat, renderTranscript, transcriptPin, readingAnchor, capturePrependSeam, compensatePrependShift, resetPinnedFloorsForTest, resetTranscriptObserverForTest } from "./chat.js";

const row = (id) => ({ id, role: "user", content: `m${id}`, timestamp: "2026-08-01T00:00:00Z" });

beforeEach(() => {
  state.sessions = [{ session_id: "s1", title: "T", updated_at: "2026-06-20T01:00:00Z", message_count: 0 }];
  state.selectedSessionId = "s1";
  state.providerConfig = { providers: [] };
  state.info = { model: "local" };
  state.streaming = null;
  state.error = null;
  state.centerTab = "chat";
  state.viewMode = "chat";
  state.history = [row(2)];
  state.historyOffset = 1;
  state.historyWindowSide = "tail";
  state.pendingHistoryPrepend = false;
  transcriptPin.rePin(null);
  transcriptPin._scrollbarDrag = false;
  transcriptPin._intentUntil = 0;
  readingAnchor.clear();
  resetPinnedFloorsForTest();
  resetTranscriptObserverForTest();
});

afterEach(() => {
  const list = chat.querySelector(".message-list");
  if (list) {
    delete list.scrollHeight;
    delete list.clientHeight;
  }
});

describe("prepend seam helpers", () => {
  it("captures the first keyed block that is not the history-gap marker", () => {
    const list = document.createElement("div");
    const gap = document.createElement("div");
    gap.setAttribute("data-tkey", "history-gap");
    const seam = document.createElement("div");
    seam.setAttribute("data-tkey", "msg-2");
    const unkeyed = document.createElement("div");
    list.append(gap, seam, unkeyed);
    seam.getBoundingClientRect = () => ({ top: 120, bottom: 320, height: 200 });
    const captured = capturePrependSeam(list);
    expect(captured.el).toBe(seam);
    expect(captured.top).toBe(120);
  });

  it("returns null with nothing keyed on screen", () => {
    const list = document.createElement("div");
    const gap = document.createElement("div");
    gap.setAttribute("data-tkey", "history-gap");
    list.append(gap);
    expect(capturePrependSeam(list)).toBeNull();
    expect(capturePrependSeam(null)).toBeNull();
  });

  it("writes the scroll offset by the seam's drift when it is real", () => {
    const list = document.createElement("div");
    list.className = "message-list";
    const seam = document.createElement("div");
    seam.setAttribute("data-tkey", "msg-2");
    list.append(seam);
    document.body.append(list);
    let top = 120;
    seam.getBoundingClientRect = () => ({ top, bottom: top + 200, height: 200 });
    const captured = capturePrependSeam(list);
    top = 1320; // the engine laid the prepended rows in above the seam
    list.scrollTop = 300;
    expect(compensatePrependShift(captured)).toBe(true);
    expect(list.scrollTop).toBe(1500);
    list.remove();
  });

  it("ignores sub-pixel drift and a seam the patch dropped", () => {
    const list = document.createElement("div");
    list.className = "message-list";
    const seam = document.createElement("div");
    seam.setAttribute("data-tkey", "msg-2");
    list.append(seam);
    document.body.append(list);
    let top = 120;
    seam.getBoundingClientRect = () => ({ top, bottom: top + 200, height: 200 });
    const captured = capturePrependSeam(list);
    top = 120.5;
    list.scrollTop = 300;
    expect(compensatePrependShift(captured)).toBe(false);
    expect(list.scrollTop).toBe(300);
    seam.remove();
    expect(compensatePrependShift(captured)).toBe(false);
    expect(list.scrollTop).toBe(300);
    list.remove();
  });
});

describe("prepend compensation through the transcript paint", () => {
  it("holds the reading position when a pending prepend paints", () => {
    renderChat();
    const list = chat.querySelector(".message-list");
    Object.defineProperty(list, "clientHeight", { value: 500, configurable: true });
    Object.defineProperty(list, "scrollHeight", { value: 5000, configurable: true });
    const seam = list.querySelector('[data-tkey="msg-2"]');
    expect(seam).toBeTruthy();
    // The seam's viewport position derives from the DOM itself: once the
    // older rows exist, the laid-out position sits 1200px lower — exactly
    // the shift the compensation exists to undo.
    const prepended = [row(0), row(1)];
    Object.defineProperty(seam, "getBoundingClientRect", {
      configurable: true,
      value: () => ({
        top: prepended.every((r) => list.querySelector(`[data-tkey="msg-${r.id}"]`)) ? 1200 : 0,
        bottom: 1400,
        height: 200,
      }),
    });
    transcriptPin.enabled = false;
    state.pendingHistoryPrepend = true;
    state.history = [...prepended, ...state.history];
    list.scrollTop = 40;
    renderTranscript({ full: true });
    expect(list.scrollTop).toBe(1240);
    expect(state.pendingHistoryPrepend).toBe(false);
  });

  it("spends the flag without touching the scroll while the pin is enabled", () => {
    renderChat();
    const list = chat.querySelector(".message-list");
    Object.defineProperty(list, "clientHeight", { value: 500, configurable: true });
    Object.defineProperty(list, "scrollHeight", { value: 5000, configurable: true });
    list.scrollTop = 40;
    state.pendingHistoryPrepend = true;
    state.history = [row(0), row(1), ...state.history];
    renderTranscript({ full: true });
    expect(list.scrollTop).toBe(40);
    expect(state.pendingHistoryPrepend).toBe(false);
  });

  it("leaves the scroll alone when no prepend is pending", () => {
    renderChat();
    const list = chat.querySelector(".message-list");
    Object.defineProperty(list, "clientHeight", { value: 500, configurable: true });
    Object.defineProperty(list, "scrollHeight", { value: 5000, configurable: true });
    transcriptPin.enabled = false;
    list.scrollTop = 40;
    renderTranscript({ full: true });
    expect(list.scrollTop).toBe(40);
  });
});
