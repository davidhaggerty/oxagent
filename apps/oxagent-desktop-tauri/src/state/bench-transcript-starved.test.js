// A watched cell whose live feed drops: the pane must keep advancing.
//
// The cell keeps running; only the event stream died (a transport error tears it
// down quietly and latches the attach for that run). Nothing else in the pane
// re-reads while a run is live, so without the poll's own re-read the transcript
// sat on the snapshot it opened with for the rest of the cell — reading as a
// frozen benchmark when the DB was moving the whole time.
//
// Kept in its own file: firing the transport error latches the attach failure in
// the streaming module, which is per-file module state, and the other pins in
// `bench-transcript.test.js` would inherit it.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state, invokeMock } from "../test/_harness.js";
import * as api from "../api.js";

const CELL = "benchmark-task:run-1:0:0";

/// The oxloop events channel's invoke. Opening a cell also reads the in-flight
/// turn's text (`/oxloop/live`), so the newest call is not always the stream.
function streamChannel() {
  return invokeMock.mock.calls.filter(([cmd]) => cmd === "stream_oxloop_events").at(-1)[1].onEvent;
}

const { openBenchmarkTranscript, closeBenchmarkTranscript, benchTranscriptStream } =
  await import("./bench-transcript.js");

let fetchSpy;
let runSpy;

beforeEach(() => {
  vi.useFakeTimers();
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

describe("bench cell transcript — a starved feed", () => {
  it("keeps landing the cell's persisted rows while the run goes on", async () => {
    openBenchmarkTranscript({ sessionId: CELL });
    await vi.advanceTimersByTimeAsync(0);
    expect(state.streams[CELL]?.attached).toBe(true);

    const channel = streamChannel();
    channel.onmessage({ type: "error" });
    expect(state.streams[CELL]).toBeUndefined();

    fetchSpy.mockResolvedValue([
      { id: 1, role: "user", content: "[Benchmark task 1/1: pagoda] build it" },
      { id: 2, role: "assistant", content: "wrote pagoda.html" },
    ]);
    await vi.advanceTimersByTimeAsync(3000);

    expect(state.benchTranscript.messages).toHaveLength(2);
    expect(state.benchTranscript.messages[1].content).toBe("wrote pagoda.html");
    // A starved feed is re-read on every tick, not given up on.
    expect(benchTranscriptStream()).toBeNull();
    runSpy.mockResolvedValue({ run_id: "run-a" });
    await vi.advanceTimersByTimeAsync(3000);
    expect(fetchSpy.mock.calls.length).toBeGreaterThan(2);
  });

  it("re-attaches the dropped feed once the retry window passes", async () => {
    // The attach guard is a backoff, never a ban: a watched cell has no other
    // liveness source, so the failed-subscribe record must expire and let the
    // watch poll re-subscribe while the run is still going.
    openBenchmarkTranscript({ sessionId: CELL });
    await vi.advanceTimersByTimeAsync(0);
    streamChannel().onmessage({ type: "error" });
    expect(benchTranscriptStream()).toBeNull();

    // Still inside the backoff: the poll must not hammer the dead subscribe.
    await vi.advanceTimersByTimeAsync(3000);
    expect(benchTranscriptStream()).toBeNull();

    // Past it: the next tick re-subscribes and the live tail is back.
    await vi.advanceTimersByTimeAsync(12_000);
    expect(benchTranscriptStream()?.attached).toBe(true);
  });

  it("reopening the cell retries at once, without waiting out the backoff", async () => {
    openBenchmarkTranscript({ sessionId: CELL });
    await vi.advanceTimersByTimeAsync(0);
    streamChannel().onmessage({ type: "error" });
    expect(benchTranscriptStream()).toBeNull();

    // The operator asking for the transcript again IS the retry.
    openBenchmarkTranscript({ sessionId: CELL });
    await vi.advanceTimersByTimeAsync(0);
    expect(benchTranscriptStream()?.attached).toBe(true);
  });

  it("a failed re-read keeps the retry clock running", async () => {
    // The tick is the only thing that retries the feed, so a re-read that fails
    // must not stop it: a live cell would sit on "reconnecting" with nothing
    // reconnecting until the pane was reopened.
    openBenchmarkTranscript({ sessionId: CELL });
    await vi.advanceTimersByTimeAsync(0);
    streamChannel().onmessage({ type: "error" });

    // Reads fail hard (not the "not found" that means not-started) for a while.
    fetchSpy.mockRejectedValue(new Error("gateway blip"));
    await vi.advanceTimersByTimeAsync(20_000);
    // The rows already on screen stay — a blip never blanked the transcript.
    expect(state.benchTranscript.messages.length).toBeGreaterThan(0);
    expect(state.benchTranscript.error).toBeNull();

    // Reads recover: the pane keeps its rows and the feed is back, so the
    // transcript is live again rather than stuck on a snapshot.
    fetchSpy.mockResolvedValue([{ id: 1, role: "user", content: "still here" }]);
    await vi.advanceTimersByTimeAsync(4_000);
    expect(state.benchTranscript.error).toBeNull();
    expect(benchTranscriptStream()?.attached).toBe(true);
  });
});
