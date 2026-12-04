// The stalled-run banner must not assert what it cannot know.
//
// The detector knows exactly one thing: no observable activity for ~5 minutes.
// From that it cannot tell a dead backend from a run that is legitimately
// quiet — a long tool call, a slow provider, a hard reasoning step all go
// silent, and the turn watchdog allows 30 minutes.
//
// The banner nonetheless said "the run looks stuck" and led with "Stop it and
// re-send". That is the interruption-honesty failure this loop exists to
// remove: an unverifiable claim welded to a button whose effect is to kill a
// run that may be working. The mirror-image risk is real too — the detector
// exists precisely so "a dead backend must never look like a busy one", and
// telling a busy backend it looks stuck walks the operator into the same
// mistake from the other side.
//
// What it can honestly say: the observable fact, the benign explanation, the
// bound the harness really enforces, and Stop as the operator's choice.
//
// The detector itself is covered by run-watch-stall.test.js; this file drives
// it for real (a frozen `last_event_at` plus the threshold) and pins the COPY.

import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { state, invokeMock } from "../test/_harness.js";
import { runStalledBanner } from "./chat.js";

const ORIGINAL_THRESHOLD = { thresholdMs: null };
let runWatch;

async function driveAStalledRun() {
  runWatch = await import("../state/run-watch.js");
  const streaming = await import("../state/streaming.js");
  streaming.resetAttachLatchesForTest();
  runWatch.resetRunWatchForTest();
  // Trip the detector on the first tick instead of waiting five real minutes.
  runWatch.RUN_WATCH_CONFIG.thresholdMs = 0;
  state.selectedSessionId = "s1";
  state.streaming = { ...streaming.freshStreamingState("s1"), status: "done" };
  state.streams = { s1: state.streaming };
  state.oxloop = { run_id: "r1", session_id: "s1", status: "running" };
  invokeMock.mockImplementation(async (cmd) => {
    if (cmd === "gateway_request") {
      return {
        status: 200,
        body: JSON.stringify({
          active_run: {
            run_id: "r1",
            session_id: "s1",
            status: "running",
            last_event_at: new Date(Date.now() - 60_000).toISOString(),
          },
          runs: [],
        }),
      };
    }
    return "{}";
  });
  await runWatch.runWatchTick();
  return runWatch.isRunStalled();
}

beforeEach(() => {
  invokeMock.mockReset();
  state.streaming = null;
  state.streams = {};
  state.oxloop = null;
  state.swarm = null;
  state.router = null;
  state.lastRun = null;
});

afterEach(() => {
  if (ORIGINAL_THRESHOLD.thresholdMs !== null && runWatch) {
    runWatch.RUN_WATCH_CONFIG.thresholdMs = ORIGINAL_THRESHOLD.thresholdMs;
  }
});

describe("stalled-run banner honesty", () => {
  it("trips on real stall state (the fixture works)", async () => {
    ORIGINAL_THRESHOLD.thresholdMs = (await import("../state/run-watch.js")).RUN_WATCH_CONFIG.thresholdMs;
    expect(await driveAStalledRun()).toBe(true);
    expect(runStalledBanner()).not.toBe("");
  });

  it("never tells the operator a run IS stuck", async () => {
    await driveAStalledRun();
    const html = runStalledBanner();
    expect(html).not.toMatch(/looks stuck/i);
    expect(html).not.toMatch(/\bis stuck\b/i);
  });

  it("does not lead with killing and re-sending the run", async () => {
    await driveAStalledRun();
    expect(runStalledBanner()).not.toMatch(/Stop it and re-send/i);
  });

  it("states the observable fact, the benign cause, and the real bound", async () => {
    await driveAStalledRun();
    const html = runStalledBanner();
    // The fact it can actually see.
    expect(html).toMatch(/no activity/i);
    // Why that may be perfectly fine — this is what was missing, and it is the
    // whole difference between a passive note and a false alarm.
    expect(html).toMatch(/may still be|still working|long tool|slow/i);
    // The bound the harness really enforces, so waiting is an informed choice.
    expect(html).toMatch(/10 minutes|aborts/i);
  });

  it("keeps Stop as the operator's choice", async () => {
    await driveAStalledRun();
    expect(runStalledBanner()).toContain("Stop");
  });

  it("stays silent when nothing is stalled", async () => {
    await driveAStalledRun();
    runWatch.resetRunWatchForTest();
    expect(runStalledBanner()).toBe("");
  });
});