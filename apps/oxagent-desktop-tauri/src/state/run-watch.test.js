// Tests for the stalled-run watch (benches_ watch P1): a run with no
// observable activity past the threshold flags as stalled, fresh activity
// clears it, and the gateway-run snapshot poll refreshes state.oxloop and
// reloads the session when the run reaches a terminal state. The clock is
// driven with vi.setSystemTime and the threshold shrunk via RUN_WATCH_CONFIG
// so no test waits five wall-clock minutes.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state, invokeMock } from "../test/_harness.js";
import { startRunWatch, noteRunActivity, isRunStalled, runWatchTick, resetRunWatchForTest, RUN_WATCH_CONFIG } from "./run-watch.js";

beforeEach(() => {
  invokeMock.mockReset();
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-08-29T12:00:00Z"));
  RUN_WATCH_CONFIG.thresholdMs = 60 * 1000;
  resetRunWatchForTest();
  state.gatewayDown = false;
  state.streaming = null;
  state.oxloop = null;
  state.selectedSessionId = "s1";
  state.sessions = [{ session_id: "s1", title: "T" }];
  state.history = [];
});

afterEach(() => {
  RUN_WATCH_CONFIG.thresholdMs = 5 * 60 * 1000;
  vi.useRealTimers();
});

const GATEWAY_RUN = (events) => ({
  run_id: "run-1",
  session_id: "s1",
  status: "running",
  events,
});

const EV_AT = (iso) => ({ name: "oxloop.iteration", timestamp: iso });

describe("stalled-run watch", () => {
  it("does not flag a stall when nothing is running", async () => {
    vi.setSystemTime(new Date("2026-08-29T12:30:00Z"));
    await runWatchTick();
    expect(isRunStalled()).toBe(false);
  });

  it("flags a gateway run whose events stopped past the threshold", async () => {
    state.oxloop = GATEWAY_RUN([EV_AT("2026-08-29T11:59:00Z")]);
    // The snapshot poll answers with the same (old) events.
    invokeMock.mockResolvedValue({
      status: 200,
      body: JSON.stringify({ active_run: GATEWAY_RUN([EV_AT("2026-08-29T11:59:00Z")]) }),
    });
    await runWatchTick(); // fresh run — activity clock takes the event stamp
    expect(isRunStalled()).toBe(false);
    vi.setSystemTime(new Date("2026-08-29T12:05:00Z")); // 6 minutes after the last event
    invokeMock.mockResolvedValue({
      status: 200,
      body: JSON.stringify({ active_run: GATEWAY_RUN([EV_AT("2026-08-29T11:59:00Z")]) }),
    });
    await runWatchTick();
    expect(isRunStalled()).toBe(true);
  });

  it("fresh activity clears the stall", async () => {
    state.oxloop = GATEWAY_RUN([EV_AT("2026-08-29T11:50:00Z")]);
    invokeMock.mockResolvedValue({
      status: 200,
      body: JSON.stringify({ active_run: GATEWAY_RUN([EV_AT("2026-08-29T11:50:00Z")]) }),
    });
    vi.setSystemTime(new Date("2026-08-29T12:05:00Z"));
    await runWatchTick();
    expect(isRunStalled()).toBe(true);
    // New observable activity (a token, a tool call…) un-stalls immediately.
    noteRunActivity();
    expect(isRunStalled()).toBe(false);
  });

  it("a run that finished while watched is cleared and the session reloaded", async () => {
    state.oxloop = GATEWAY_RUN([EV_AT("2026-08-29T11:59:00Z")]);
    invokeMock.mockResolvedValue({
      status: 200,
      body: JSON.stringify({ active_run: null, runs: [{ run_id: "run-1", status: "interrupted" }] }),
    });
    await runWatchTick();
    expect(state.oxloop).toBeNull();
    expect(isRunStalled()).toBe(false);
    // loadSession fired (history/oxloop/feedback re-reads through the proxy).
    expect(invokeMock.mock.calls.some((c) => c[1]?.path?.includes("/history"))).toBe(true);
  });

  it("a healthy client-side stream stands down the snapshot poll (the stream feeds the clock)", async () => {
    state.streaming = { sessionId: "s1", status: "streaming" };
    vi.setSystemTime(new Date("2026-08-29T12:00:30Z"));
    noteRunActivity();
    await runWatchTick();
    // A stream still receiving frames does not need a gateway snapshot.
    expect(invokeMock.mock.calls.length).toBe(0);
    expect(isRunStalled()).toBe(false);
    // Past the threshold the clock flags the stall (without noteRunActivity).
    vi.setSystemTime(new Date("2026-08-29T12:30:00Z"));
    await runWatchTick();
    expect(isRunStalled()).toBe(true);
    noteRunActivity();
    expect(isRunStalled()).toBe(false);
  });

  it("a stall-silent stream whose gateway run is gone is torn down (orphaned SSE)", async () => {
    // The SSE dropped before the terminal frame: the stream entry is stuck
    // non-terminal, so isStreaming() stays true and the composer stays busy.
    // The watch must ask the gateway once the stall threshold trips, see the
    // run is gone, and run the standard finalize (settled status → session
    // reload → streaming state cleared) — previously this state was permanent.
    state.streaming = { sessionId: "s1", status: "streaming", events: [], toolTimeline: [] };
    state.sendingSessions = ["s1"];
    invokeMock.mockResolvedValue({
      status: 200,
      body: JSON.stringify({ active_run: null, runs: [{ run_id: "run-1", status: "completed" }] }),
    });
    vi.setSystemTime(new Date("2026-08-29T12:30:00Z")); // 30 min of silence
    await runWatchTick();
    // The bubble settles synchronously; the finalize's reload + clear are async.
    expect(state.streaming?.status).toBe("stopped");
    expect(state.sendingSessions).toEqual([]);
    await vi.waitFor(() => expect(state.streaming).toBeNull());
    // loadSession fired (history re-read through the proxy).
    expect(invokeMock.mock.calls.some((c) => c[1]?.path?.includes("/history"))).toBe(true);
    // The watch resets instead of re-flagging the cleared stream as stalled.
    expect(isRunStalled()).toBe(false);
  });

  it("a stall-silent stream whose gateway run is STILL ACTIVE is re-attached (blind view heals)", async () => {
    // The view receives nothing while the run keeps producing events — the
    // exact shape of a silently dead SSE under a live run. Healing the stall
    // clock here used to silence the stalled flag forever with the view still
    // blind; the fix re-attaches, so the view rejoins the live events.
    state.streaming = { sessionId: "s1", status: "streaming", events: [], toolTimeline: [] };
    // First tick inside the observation window warms the clock (the session-
    // switch guard starts observing now); the run-stream pair is silent.
    vi.setSystemTime(new Date("2026-08-29T12:00:30Z"));
    await runWatchTick();
    // 29.5 minutes of total silence later, the snapshot says the run produced
    // an event 10 s ago — this view is provably blind while the run is alive.
    invokeMock.mockResolvedValue({
      status: 200,
      body: JSON.stringify({ active_run: GATEWAY_RUN([EV_AT("2026-08-29T12:29:50Z")]) }),
    });
    vi.setSystemTime(new Date("2026-08-29T12:30:00Z"));
    await runWatchTick();
    // A fresh attached stream owns the surface (the old entry is gone), the
    // run banner reflects the still-active run, and the re-attach SSE is
    // subscribed so the replay + live tail resume.
    expect(state.streaming).not.toBeNull();
    expect(state.streaming.attached).toBe(true);
    expect(state.oxloop?.run_id).toBe("run-1");
    expect(invokeMock).toHaveBeenCalledWith(
      "stream_oxloop_events",
      expect.objectContaining({
        path: "/api/v1/sessions/s1/oxloop/events?since_seq=0",
      }),
    );
  });

  it("a stall-silent stream whose gateway run is quiet on both sides keeps waiting", async () => {
    // Snapshot-stale silence means both ends are genuinely quiet (a long
    // model call with no frames at all) — no re-attach, the stream waits.
    state.streaming = { sessionId: "s1", status: "streaming", events: [], toolTimeline: [] };
    vi.setSystemTime(new Date("2026-08-29T12:00:30Z"));
    await runWatchTick();
    invokeMock.mockResolvedValue({
      status: 200,
      body: JSON.stringify({ active_run: GATEWAY_RUN([EV_AT("2026-08-29T11:50:00Z")]) }),
    });
    vi.setSystemTime(new Date("2026-08-29T12:30:00Z"));
    await runWatchTick();
    expect(state.streaming).not.toBeNull();
    expect(state.streaming.attached).toBeUndefined();
    expect(invokeMock).not.toHaveBeenCalledWith(
      "stream_oxloop_events",
      expect.anything(),
    );
  });

  it("startRunWatch is idempotent", () => {
    startRunWatch();
    const first = vi.getTimerCount();
    startRunWatch();
    expect(vi.getTimerCount()).toBe(first);
  });
});

describe("idle-side gateway run adoption", () => {
  it("adopts a runtime-launched run: state.oxloop set and the re-attach SSE subscribed", async () => {
    // Idle desktop (no stream, no oxloop) — the pre-fix watch stood down here
    // and a goal-drain run rendered nothing for its whole life.
    expect(state.oxloop).toBeNull();
    invokeMock.mockResolvedValue({
      status: 200,
      body: JSON.stringify({ active_run: GATEWAY_RUN([EV_AT("2026-08-29T11:59:50Z")]) }),
    });
    await runWatchTick();
    expect(state.oxloop?.run_id).toBe("run-1");
    // attachActiveRun subscribes the session's oxloop event stream through
    // the Tauri bridge — the live bubble's source for reasoning/tool events.
    expect(invokeMock).toHaveBeenCalledWith(
      "stream_oxloop_events",
      expect.objectContaining({
        path: "/api/v1/sessions/s1/oxloop/events?since_seq=0",
      }),
    );
  });

  it("stays idle when the snapshot shows no active run", async () => {
    invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ active_run: null }) });
    await runWatchTick();
    expect(state.oxloop).toBeNull();
    expect(invokeMock).not.toHaveBeenCalledWith(
      "stream_oxloop_events",
      expect.anything(),
    );
  });
});

// ── F-DP-26: the snapshot polls read one field — detail=false ──

it("polls the gateway snapshot with detail=false (F-DP-26)", async () => {
  state.oxloop = GATEWAY_RUN([EV_AT("2026-08-29T11:59:00Z")]);
  invokeMock.mockResolvedValue({
    status: 200,
    body: JSON.stringify({ active_run: GATEWAY_RUN([EV_AT("2026-08-29T11:59:00Z")]) }),
  });
  await runWatchTick();
  // Snapshot GETs only — the re-attach SSE (`/oxloop/events`) is a
  // different endpoint with its own contract.
  const oxloopPaths = invokeMock.mock.calls
    .map(([cmd, args]) => args?.path)
    .filter((path) => /\/oxloop\?/.test(path ?? ""));
  expect(oxloopPaths.length).toBeGreaterThan(0);
  for (const path of oxloopPaths) {
    expect(path).toContain("detail=false");
  }
});
