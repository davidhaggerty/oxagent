import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";

// The shared run-snapshot poller: self-clearing tick, silence-lease
// retirement, and re-arm. The swarm/run-poll behavior (originally #749) lives
// here now; the module-level tests pin the lifetime semantics the callers (and
// the router swap) rely on.

async function importPoller() {
  return import("./poller.js");
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
});

describe("armRunSnapshotPoll — silence lease lifetime semantics", () => {
  it("ticks onTick each interval and stops when onTick signals terminal", async () => {
    const { armRunSnapshotPoll } = await importPoller();
    const fetched = [];
    let terminal = false;
    armRunSnapshotPoll({
      sessionId: "s1",
      runId: "run-1",
      intervalMs: 3000,
      idleSilenceMs: 60_000,
      isActive: () => !terminal && true,
      fingerprint: () => JSON.stringify({ status: "running" }),
      onTick: async () => {
        fetched.push(Date.now());
        return false;
      },
    });
    await vi.advanceTimersByTimeAsync(10 * 1000);
    expect(fetched.length).toBeGreaterThan(0);
    terminal = true;
    await vi.advanceTimersByTimeAsync(9 * 1000);
    const afterTerminal = fetched.length;
    await vi.advanceTimersByTimeAsync(10 * 1000);
    expect(fetched.length).toBe(afterTerminal);
  });

  it("retires after idleSilenceMs of an unchanging fingerprint", async () => {
    const { armRunSnapshotPoll } = await importPoller();
    let ticks = 0;
    armRunSnapshotPoll({
      sessionId: "s1",
      runId: "run-1",
      intervalMs: 1000,
      idleSilenceMs: 5000,
      isActive: () => true,
      fingerprint: () => JSON.stringify({ status: "running" }),
      onTick: async () => { ticks += 1; return false; },
    });
    await vi.advanceTimersByTimeAsync(10 * 1000);
    const retired = ticks;
    expect(retired).toBeGreaterThan(1);
    await vi.advanceTimersByTimeAsync(3000);
    expect(ticks).toBe(retired);
  });

  it("renews the lease when a tick's own fetch observes change", async () => {
    // The lease compares the fingerprint before vs after each tick — a tick
    // that observes new state (e.g. a board note landing) pushes the deadline
    // forward. Without the renewal the poll would retire ~idleSilenceMs after
    // arm; with it, the mid-window change keeps it alive past that point.
    const { armRunSnapshotPoll } = await importPoller();
    let changed = false;
    let ticks = 0;
    armRunSnapshotPoll({
      sessionId: "s1",
      runId: "run-1",
      intervalMs: 1000,
      idleSilenceMs: 4000,
      isActive: () => true,
      fingerprint: () => JSON.stringify({ t: changed ? "b" : "a" }),
      onTick: async () => {
        ticks += 1;
        // A change lands on the 5th tick — like a mid-window board update.
        if (ticks === 5) changed = true;
        return false;
      },
    });
    await vi.advanceTimersByTimeAsync(6 * 1000);
    const renewed = ticks;
    expect(renewed).toBeGreaterThan(5, "the change renewed the lease mid-window");
    // Past where the ORIGINAL lease would have died: without the renewal the
    // poll retires at the first tick where elapsed > idleSilenceMs (~5s); with
    // the mid-window renewal it keeps ticking until 4s after the change.
    await vi.advanceTimersByTimeAsync(4000);
    expect(ticks).toBeGreaterThan(renewed);
  });

  it("re-arms a retired poll with a fresh tick (the probe re-arms)", async () => {
    const { armRunSnapshotPoll, isRunSnapshotPollArmed } = await importPoller();
    let ticks = 0;
    armRunSnapshotPoll({
      sessionId: "s1",
      runId: "run-1",
      intervalMs: 1000,
      idleSilenceMs: 5000,
      isActive: () => true,
      fingerprint: () => JSON.stringify({ status: "running" }),
      onTick: async () => { ticks += 1; return false; },
    });
    await vi.advanceTimersByTimeAsync(10 * 1000);
    expect(isRunSnapshotPollArmed("s1", "run-1")).toBe(false);
    const retired = ticks;
    // A later phase transition (SSE progress) re-arms the same run.
    armRunSnapshotPoll({
      sessionId: "s1",
      runId: "run-1",
      intervalMs: 1000,
      idleSilenceMs: 5000,
      isActive: () => true,
      fingerprint: () => JSON.stringify({ status: "running" }),
      onTick: async () => { ticks += 1; return false; },
    });
    expect(isRunSnapshotPollArmed("s1", "run-1")).toBe(true);
    await vi.advanceTimersByTimeAsync(3000);
    expect(ticks).toBeGreaterThan(retired);
  });
});
it("keeps concurrent session polls alive and retires them independently", async () => {
  const { armRunSnapshotPoll, isRunSnapshotPollArmed } = await importPoller();
  const tick = vi.fn();
  for (const sessionId of ["first", "second"]) {
    armRunSnapshotPoll({
      sessionId, runId: "run", idleSilenceMs: 30000,
      isActive: () => true, fingerprint: () => "",
      onTick: () => { tick(sessionId); return sessionId === "first"; },
    });
  }
  await vi.advanceTimersByTimeAsync(6000);
  expect(tick.mock.calls).toEqual([["first"], ["second"], ["second"]]);
  expect(isRunSnapshotPollArmed("first", "run")).toBe(false);
  expect(isRunSnapshotPollArmed("second", "run")).toBe(true);
  await vi.advanceTimersByTimeAsync(30000);
});
