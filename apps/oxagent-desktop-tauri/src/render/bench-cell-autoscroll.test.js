// The bench transcript's follow-the-tail pin.
//
// A watched cell paints continuously now, so the pane has to hold the same
// scroll contract the chat transcript does: a view opens at the tail and
// follows every paint; scrolling up releases the pin (the operator's reading
// position wins over the stream); returning to the tail re-arms it. The
// decision math is pure (`benchPinDecision`), so the wiring cases stub the
// scroller's geometry and drive the same listener the app arms.

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat } from "../test/_harness.js";
import { renderChat } from "../render.js";
import { autoscrollBenchTranscript, benchPinDecision, BENCH_PIN_SLACK } from "./chat.js";
import { freshStreamingState } from "../state/streaming.js";

const CELL = "benchmark-task:run-1:0:0";

beforeEach(() => {
  state.centerTab = "benchmarks";
  state.viewMode = "benchmark-cell";
  state.theme = "dark";
  state.streaming = null;
  state.streams = {};
  state.benchTranscript = {
    sessionId: CELL,
    title: "pagoda · deepseek-flash",
    meta: "deepseek-flash · running",
    messages: [{ id: 1, role: "user", content: "[Benchmark task 1/1: pagoda] build the scene" }],
    loading: false,
    error: null,
    runId: "run-a",
  };
  state.streams[CELL] = { ...freshStreamingState(CELL), status: "streaming", content: "Assembling…" };
  renderChat();
});

/// Stub the scroller's geometry (happy-dom does no layout) and mirror real
/// scroll semantics in the scrollTop setter: setting it fires the scroll event
/// the pin listener reads, exactly as a browser would.
function stubScroller() {
  const list = chat.querySelector('#transcript[data-bench-cell="true"] .message-list');
  let top = 0;
  const geometry = { scrollHeight: 5000, clientHeight: 500 };
  for (const [key, value] of Object.entries(geometry)) {
    Object.defineProperty(list, key, { configurable: true, get: () => value });
  }
  Object.defineProperty(list, "scrollTop", {
    configurable: true,
    get: () => top,
    set: (next) => {
      top = next;
      list.dispatchEvent(new Event("scroll"));
    },
  });
  return list;
}

describe("benchPinDecision — the pure pin math", () => {
  it("is pinned at the bottom and within the slack band", () => {
    expect(benchPinDecision(4500, 500, 5000)).toBe(true);
    expect(benchPinDecision(5000 - 500 - BENCH_PIN_SLACK, 500, 5000)).toBe(true);
  });
  it("is released anywhere above the slack band", () => {
    expect(benchPinDecision(2000, 500, 5000)).toBe(false);
    expect(benchPinDecision(0, 500, 5000)).toBe(false);
  });
});

describe("bench transcript pin — the wiring", () => {
  it("a fresh view snaps to the tail", () => {
    const list = stubScroller();
    autoscrollBenchTranscript();
    expect(list.scrollTop).toBe(5000);
  });

  it("scrolling up releases the pin — paints stop yanking the view", () => {
    const list = stubScroller();
    autoscrollBenchTranscript();
    // The operator scrolls up to reread something…
    list.scrollTop = 2000;
    // …and the next paint must NOT snap back down.
    autoscrollBenchTranscript();
    expect(list.scrollTop).toBe(2000);
  });

  it("returning to the tail re-arms the pin", () => {
    const list = stubScroller();
    autoscrollBenchTranscript();
    list.scrollTop = 2000;
    autoscrollBenchTranscript();
    // Back down within the slack band: the pin re-arms and follows again.
    list.scrollTop = 4700;
    autoscrollBenchTranscript();
    expect(list.scrollTop).toBe(5000);
  });

  it("a different cell re-pins, like a fresh view", () => {
    const list = stubScroller();
    autoscrollBenchTranscript();
    list.scrollTop = 2000;
    autoscrollBenchTranscript();
    state.benchTranscript = { ...state.benchTranscript, sessionId: "benchmark-task:run-1:0:1" };
    autoscrollBenchTranscript();
    expect(list.scrollTop).toBe(5000);
  });
});
