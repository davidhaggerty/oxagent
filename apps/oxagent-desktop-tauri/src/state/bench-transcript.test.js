// The Bench pane's cell transcript: reading, watching, and the hand-back.
//
// A cell is a real supervised session, so watching one attaches ITS run's event
// stream into `state.streams[<cell session>]` — never `state.streaming`, which
// the chat pane reads as "the thread on screen". These pins cover the three
// transitions the pane has to get right: open (read history), watch (attach the
// run + poll it), and end (stop the watch, re-read the persisted rows so the
// finished answer lands as a real message instead of a live tail that can never
// refresh again).

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state, invokeMock } from "../test/_harness.js";
import * as api from "../api.js";

const CELL = "benchmark-task:run-1:0:0";

const {
  openBenchmarkTranscript,
  closeBenchmarkTranscript,
  benchTranscriptStream,
  isWatchingBenchmarkTranscript,
} = await import("./bench-transcript.js");

let fetchSpy;
let runSpy;

beforeEach(() => {
  vi.useFakeTimers();
  // The attach path calls `invoke("stream_oxloop_events")` and chains
  // catch/finally off its promise; a mock that returns undefined would throw and
  // leave the attach latch set forever, blocking every later attach in this file.
  invokeMock.mockReset();
  invokeMock.mockResolvedValue(undefined);
  state.streams = {};
  state.streaming = null;
  state.benchTranscript = null;
  fetchSpy = vi.spyOn(api, "fetchSessionHistory").mockResolvedValue([
    { id: 1, role: "user", content: "[Benchmark task 1/1: pagoda] build it" },
  ]);
  runSpy = vi.spyOn(api, "getActiveRun").mockResolvedValue({ run_id: "run-a" });
});

afterEach(() => {
  closeBenchmarkTranscript();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

/// Opening kicks off an async read; one timer/microtask flush settles it.
async function flush() {
  await vi.advanceTimersByTimeAsync(0);
}

describe("bench cell transcript — open", () => {
  it("reads the cell's persisted history into the pane's own slot", async () => {
    openBenchmarkTranscript({ sessionId: CELL, title: "pagoda · deepseek-flash" });
    await flush();
    expect(fetchSpy).toHaveBeenCalledWith(CELL, expect.any(Number));
    expect(state.benchTranscript.sessionId).toBe(CELL);
    expect(state.benchTranscript.loading).toBe(false);
    expect(state.benchTranscript.messages).toHaveLength(1);
    expect(state.benchTranscript.title).toBe("pagoda · deepseek-flash");
  });

  it("surfaces a failed history read in place, once", async () => {
    fetchSpy.mockRejectedValueOnce(new Error("gateway unreachable"));
    openBenchmarkTranscript({ sessionId: CELL });
    await flush();
    expect(state.benchTranscript.error).toBe("gateway unreachable");
    expect(state.benchTranscript.loading).toBe(false);
  });

  it("reads a cell that has not started yet as pending, and waits for it", async () => {
    // The gateway has no session row until the runner reaches the cell, so BOTH
    // reads miss: history is not found and the liveness probe has no session.
    fetchSpy.mockRejectedValueOnce(new Error(`Session '${CELL}' not found`));
    runSpy.mockRejectedValueOnce(new Error(`Session '${CELL}' not found`));
    openBenchmarkTranscript({ sessionId: CELL });
    await flush();
    expect(state.benchTranscript.pending).toBe(true);
    // A cell that has not started is not a failure…
    expect(state.benchTranscript.error).toBeNull();
    // …and the watch keeps looking, so the transcript opens when it begins.
    expect(isWatchingBenchmarkTranscript()).toBe(true);

    // The runner reaches the cell: the next tick finds the row and attaches.
    fetchSpy.mockResolvedValue([{ id: 1, role: "user", content: "started" }]);
    runSpy.mockResolvedValue({ run_id: "run-a" });
    await vi.advanceTimersByTimeAsync(3000);
    expect(state.benchTranscript.pending).toBe(false);
    expect(state.benchTranscript.messages).toHaveLength(1);
    expect(state.streams[CELL]?.attached).toBe(true);
  });

  it("a superseded open never overwrites the cell that replaced it", async () => {
    let releaseFirst;
    fetchSpy.mockImplementationOnce(
      () => new Promise((resolve) => { releaseFirst = () => resolve([{ id: 1, role: "user", content: "first" }]); }),
    );
    openBenchmarkTranscript({ sessionId: "benchmark-task:run-1:0:0" });
    openBenchmarkTranscript({ sessionId: "benchmark-task:run-1:0:1" });
    await flush();
    // The first read lands late; the pane must still show the second cell.
    releaseFirst();
    await flush();
    expect(state.benchTranscript.sessionId).toBe("benchmark-task:run-1:0:1");
    expect(state.benchTranscript.messages).toHaveLength(1);
  });
});

describe("bench cell transcript — watch", () => {
  it("attaches the cell's own stream and leaves the viewed thread alone", async () => {
    openBenchmarkTranscript({ sessionId: CELL });
    await flush();
    // The stream lives under the cell's session id…
    expect(state.streams[CELL]?.attached).toBe(true);
    expect(benchTranscriptStream()).toBe(state.streams[CELL]);
    // …and the chat pane's view mirror was never pointed at it.
    expect(state.streaming).toBeNull();
    expect(isWatchingBenchmarkTranscript()).toBe(true);
  });

  it("a cell with no live run is read, not watched", async () => {
    runSpy.mockResolvedValue(null);
    openBenchmarkTranscript({ sessionId: CELL });
    await flush();
    expect(state.streams[CELL]).toBeUndefined();
    expect(isWatchingBenchmarkTranscript()).toBe(false);
    expect(state.benchTranscript.runId).toBeNull();
  });

  it("a failed liveness read still shows the transcript", async () => {
    runSpy.mockRejectedValue(new Error("no oxloop"));
    openBenchmarkTranscript({ sessionId: CELL });
    await flush();
    expect(state.benchTranscript.messages).toHaveLength(1);
    expect(state.benchTranscript.error).toBeNull();
  });

  it("a cell its row called live keeps looking until the run registers", async () => {
    // The launching row is painted a beat before the cell's run exists, so the
    // opening read finds nothing. Polling only once a run id is known left that
    // pane frozen on its snapshot for the whole run.
    runSpy.mockResolvedValue(null);
    openBenchmarkTranscript({ sessionId: CELL, runLive: true });
    await flush();
    expect(isWatchingBenchmarkTranscript()).toBe(true);
    expect(state.streams[CELL]).toBeUndefined();

    // The run registers a poll later: the pane attaches without being reopened.
    runSpy.mockResolvedValue({ run_id: "run-late" });
    await vi.advanceTimersByTimeAsync(3000);
    expect(state.streams[CELL]?.attached).toBe(true);
    expect(benchTranscriptStream()).toBe(state.streams[CELL]);
    expect(state.benchTranscript.runId).toBe("run-late");
  });

  it("a live claim that never resolves stops looking", async () => {
    // A row that said "running" for a cell whose run already ended must not poll
    // forever: the miss budget is bounded, and the pill's claim dies with it.
    runSpy.mockResolvedValue(null);
    openBenchmarkTranscript({ sessionId: CELL, runLive: true });
    await flush();
    await vi.advanceTimersByTimeAsync(3000 * 25);
    expect(isWatchingBenchmarkTranscript()).toBe(false);
    expect(state.benchTranscript.runLive).toBe(false);
    expect(state.benchTranscript.runId).toBeNull();
  });
});

it("joins the snapshot after subscription readiness and folds only newer deltas", async () => {
  const oldView = state.viewMode;
  state.viewMode = "benchmark-cell";
  let resolveSeed;
  const seedSpy = vi.spyOn(api, "fetchLiveTurn").mockReturnValue(new Promise((resolve) => {
    resolveSeed = resolve;
  }));
  try {
    openBenchmarkTranscript({ sessionId: CELL });
    await flush();
    const [, attach] = invokeMock.mock.calls.find(([cmd]) => cmd === "stream_oxloop_events");
    expect(attach.path).toContain("attach_ready=1");
    expect(seedSpy).not.toHaveBeenCalled();
    attach.onEvent.onmessage({ type: "activity", payload: { attach_ready: true } });
    expect(seedSpy).toHaveBeenCalledWith(CELL);
    const deliver = (sequence, delta) => attach.onEvent.onmessage({ type: "activity", payload: {
      run_id: "run-a", sequence, transcript_attempt: 2,
      activity: { type: "content_delta", delta, delta_only: true },
    } });
    deliver(7, "prefix");
    deliver(8, " tail");
    resolveSeed({ run_id: "run-a", phase: "writing", sequence: 7, rows: [
      { kind: "content", text: "prefix", transcript_attempt: 2 },
    ] });
    await flush();
    expect(benchTranscriptStream().events.map((row) => row.text)).toEqual(["prefix tail"]);
  } finally {
    state.viewMode = oldView;
  }
});

describe("bench cell transcript — the hand-back when the run ends", () => {
  it("stops watching and re-reads the persisted rows exactly once more", async () => {
    openBenchmarkTranscript({ sessionId: CELL });
    await flush();
    expect(fetchSpy).toHaveBeenCalledTimes(1);

    // The run finishes; the next poll sees it gone.
    runSpy.mockResolvedValue(null);
    fetchSpy.mockResolvedValue([
      { id: 1, role: "user", content: "[Benchmark task 1/1: pagoda] build it" },
      { id: 2, role: "assistant", content: "Built the scene." },
    ]);
    await vi.advanceTimersByTimeAsync(3000);

    expect(isWatchingBenchmarkTranscript()).toBe(false);
    expect(state.streams[CELL]).toBeUndefined();
    expect(fetchSpy).toHaveBeenCalledTimes(2);
    expect(state.benchTranscript.messages).toHaveLength(2);
    expect(state.benchTranscript.runId).toBeNull();

    // No further polls: the watch is over, not merely idle.
    await vi.advanceTimersByTimeAsync(9000);
    expect(fetchSpy).toHaveBeenCalledTimes(2);
  });

  it("keeps watching through a transient liveness read failure", async () => {
    openBenchmarkTranscript({ sessionId: CELL });
    await flush();
    runSpy.mockRejectedValueOnce(new Error("blip"));
    await vi.advanceTimersByTimeAsync(3000);
    expect(isWatchingBenchmarkTranscript()).toBe(true);
    expect(state.streams[CELL]).toBeDefined();
  });

  it("closing the pane stops the watch and drops the cell's stream", async () => {
    openBenchmarkTranscript({ sessionId: CELL });
    await flush();
    closeBenchmarkTranscript();
    expect(isWatchingBenchmarkTranscript()).toBe(false);
    expect(state.streams[CELL]).toBeUndefined();
    expect(state.benchTranscript).toBeNull();
    expect(benchTranscriptStream()).toBeNull();
  });
});
