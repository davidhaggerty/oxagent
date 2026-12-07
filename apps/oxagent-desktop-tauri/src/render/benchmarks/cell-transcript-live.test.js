// Watching a benchmark cell: the pane's live tail.
//
// The tail is the SAME bubble the chat pane draws for a running turn
// (`streamingBubbleContent`), fed from the cell's own stream entry rather than
// from `state.streaming`. These pins cover the three things that make it safe:
// it never doubles the persisted rows, it says when it is watching, and it names
// the gap between a run ending and its persisted rows landing instead of blanking.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, chat, invokeMock } from "../../test/_harness.js";
import * as api from "../../api.js";
import { renderChat } from "../../render.js";
import { freshStreamingState } from "../../state/streaming.js";
import { openBenchmarkTranscript, closeBenchmarkTranscript } from "../../state/bench-transcript.js";

const CELL = "benchmark-task:run-1:0:0";

/// The oxloop events channel's invoke. Opening a cell also reads the in-flight
/// turn's text (`/oxloop/live`), so the newest call is not always the stream.
function streamChannel() {
  return invokeMock.mock.calls.filter(([cmd]) => cmd === "stream_oxloop_events").at(-1)[1].onEvent;
}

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
});

function liveCell(overrides = {}) {
  state.streams[CELL] = { ...freshStreamingState(CELL), status: "streaming", content: "Assembling the scene…", ...overrides };
}

describe("bench cell transcript — live tail", () => {
  it("draws the running turn under the persisted rows", () => {
    liveCell();
    renderChat();
    const list = chat.querySelector(".message-list");
    expect(list).not.toBeNull();
    // Persisted row…
    expect(list.textContent).toContain("build the scene");
    // …then the live tail, once (the tail is never a second copy of history).
    expect(list.querySelectorAll('[data-tkey="live-bubble"]')).toHaveLength(1);
    expect(list.querySelectorAll(".message.assistant.streaming")).toHaveLength(1);
    expect(list.textContent.split("Assembling the scene").length - 1).toBe(1);
  });

  it("says it is watching while the run is live", () => {
    liveCell();
    renderChat();
    expect(chat.querySelector(".cell-transcript-watching")).not.toBeNull();
    // Still a reading surface: no composer, no input, in the live case either.
    expect(chat.querySelector(".composer")).toBeNull();
    expect(chat.querySelector("textarea")).toBeNull();
  });

  it("drops the tail when the run ends, and names the reload that follows", () => {
    state.benchTranscript.runId = "run-a";
    renderChat();
    expect(chat.querySelector('[data-tkey="live-bubble"]')).toBeNull();
    expect(chat.querySelector(".cell-transcript-refresh")?.textContent).toContain("loading its final rows");
  });

  it("a finished cell has no reload note — the rows ARE the transcript", () => {
    state.benchTranscript.runId = null;
    renderChat();
    expect(chat.querySelector(".cell-transcript-refresh")).toBeNull();
    expect(chat.querySelector(".message-list").textContent).toContain("build the scene");
  });

  it("repaints in place: two renders keep one copy of each row", () => {
    liveCell();
    renderChat();
    const first = chat.querySelector("#transcript").innerHTML;
    renderChat();
    const second = chat.querySelector("#transcript").innerHTML;
    expect(second).toBe(first);
    expect(chat.querySelectorAll("#transcript")).toHaveLength(1);
    expect(chat.querySelectorAll(".message-list")).toHaveLength(1);
  });

  it("mounts the run activity strip while the cell streams (bench-ui parity)", () => {
    // The regular composer shows the live turn's motion in the run-activity
    // strip (phase, target, elapsed, quiet counter). A watched cell streams
    // through the same reducer into the same bubble — the strip is the piece
    // of that surface the cell pane never mounted, and without it the only
    // liveness signal was the watching pill.
    liveCell();
    renderChat();
    const strip = chat.querySelector(".run-activity");
    expect(strip).not.toBeNull();
    // Phase words come from the shared liveTurnPhase: status "streaming"
    // reads as "Responding", exactly as the composer's strip would.
    expect(strip.textContent).toContain("Responding");
    // The pill stays too — the strip is motion, the pill is the feed claim.
    expect(chat.querySelector(".cell-transcript-watching")).not.toBeNull();
  });

  it("a finished cell mounts no strip — nothing is moving", () => {
    state.benchTranscript.runId = null;
    renderChat();
    expect(chat.querySelector(".run-activity")).toBeNull();
  });
});

// A cell can be running with its feed not attached right now (a subscribe that
// failed, a bridge hiccup). The pane still advances — it re-reads the rows on
// the watch's poll and RETRIES the subscribe — so "watching" would be a false
// claim about the stream, but the state is an active reconnect, never a dead end.
describe("bench cell transcript — a dropped feed reconnects", () => {
  it("names the reconnect, then goes back to watching once the retry lands", async () => {
    vi.useFakeTimers();
    invokeMock.mockReset();
    invokeMock.mockResolvedValue(undefined);
    vi.spyOn(api, "fetchSessionHistory").mockResolvedValue([
      { id: 1, role: "user", content: "[Benchmark task 1/1: pagoda] build the scene" },
    ]);
    vi.spyOn(api, "getActiveRun").mockResolvedValue({ run_id: "run-a" });

    state.streams = {};
    state.streaming = null;
    state.benchTranscript = null;
    openBenchmarkTranscript({ sessionId: CELL, title: "pagoda · deepseek-flash" });
    await vi.advanceTimersByTimeAsync(0);

    renderChat();
    expect(chat.querySelector(".cell-transcript-watching")).not.toBeNull();

    // The stream fails while the run goes on: the pane keeps its watch.
    streamChannel().onmessage({ type: "error" });
    renderChat();
    expect(chat.querySelector(".cell-transcript-watching")).toBeNull();
    expect(chat.querySelector(".cell-transcript-reconnecting")?.textContent).toContain("reconnecting live feed");

    // The watch poll re-attaches past the failed-subscribe backoff — the pane
    // does not stay feedless for the rest of the run (the bug this pins).
    invokeMock.mockClear();
    await vi.advanceTimersByTimeAsync(15_000);
    renderChat();
    expect(state.streams[CELL]?.attached).toBe(true);
    expect(chat.querySelector(".cell-transcript-watching")).not.toBeNull();
    expect(chat.querySelector(".cell-transcript-reconnecting")).toBeNull();

    closeBenchmarkTranscript();
    vi.useRealTimers();
    vi.restoreAllMocks();
  });
});
