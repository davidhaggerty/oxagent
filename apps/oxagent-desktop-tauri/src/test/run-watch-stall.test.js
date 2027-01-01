// PC-4.2: the run-watch stall clock feeds from the LIGHT snapshot. The
// ?detail=false poll ships `last_event_at` (the newest event timestamp)
// instead of the `events` history — the clock reads it with identical
// semantics: the newest observable activity advances it, an older stamp
// never rewinds it, and a session whose stamps freeze ages into `stalled`.
//
// The attach is rejected on purpose: a live client stream would route the
// tick through the streaming branch (whose clock ages anyway), so only with
// the attach gone does every tick take the snapshot poll path these tests
// isolate.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state, invokeMock } from "./_harness.js";

const THRESHOLD_MS = 5 * 60 * 1000;

function gatewaySnapshot(lastEventAt) {
  return {
    status: 200,
    body: JSON.stringify({
      active_run: {
        run_id: "r1",
        session_id: "s1",
        status: "running",
        last_event_at: lastEventAt,
      },
      runs: [],
    }),
  };
}

beforeEach(async () => {
  invokeMock.mockReset();
  const streaming = await import("../state/streaming.js");
  const runWatch = await import("../state/run-watch.js");
  streaming.resetAttachLatchesForTest();
  runWatch.resetRunWatchForTest();
  runWatch.RUN_WATCH_CONFIG.thresholdMs = THRESHOLD_MS;
  state.selectedSessionId = "s1";
  state.streaming = null;
  state.oxloop = null;
  state.sendingSessionId = null;
  state.history = [];
  state.sessions = [{ session_id: "s1", title: "Test", message_count: 0 }];
  state.lastRun = null;
  state.goal = null;
  state.drafts = {};
  state.attachments = [];
  state.messageQueue = {};
});

afterEach(() => {
  vi.useRealTimers();
});

describe("run-watch stall clock on the light snapshot (PC-4.2)", () => {
  it("ages into stalled when last_event_at freezes below the threshold", async () => {
    const t0 = Date.now();
    vi.useFakeTimers();
    vi.setSystemTime(t0);
    // A finalizing ("done") stream owns the session: attachActiveRun never
    // fires, so every tick takes the snapshot poll path that feeds the
    // stall clock from the light shape.
    const { freshStreamingState } = await import("../state/streaming.js");
    state.streaming = { ...freshStreamingState("s1"), status: "done" };
    state.streams = { s1: state.streaming };
    state.oxloop = { run_id: "r1", session_id: "s1", status: "running" };
    // One event landed 10s into the watch; the gateway then goes silent —
    // every later poll returns the same frozen stamp.
    const frozenStamp = new Date(t0 + 10_000).toISOString();
    invokeMock.mockImplementation(async (cmd) => {
      if (cmd === "gateway_request") return gatewaySnapshot(frozenStamp);
      return "{}";
    });
    const { runWatchTick, isRunStalled } = await import("../state/run-watch.js");

    // t0+30s: the clock reads the fresh observation (the stamp is older, and
    // an older stamp must not rewind it).
    vi.setSystemTime(t0 + 30_000);
    await runWatchTick();
    expect(isRunStalled()).toBe(false);

    // t0+30s+threshold: the stamp froze at t0+10s — the run has aged past
    // the threshold with no newer observable activity.
    vi.setSystemTime(t0 + 30_000 + THRESHOLD_MS + 1_000);
    await runWatchTick();
    expect(isRunStalled()).toBe(true);
  });

  it("a newer last_event_at advances the clock and clears the stall", async () => {
    const t0 = Date.now();
    vi.useFakeTimers();
    vi.setSystemTime(t0);
    const { freshStreamingState } = await import("../state/streaming.js");
    state.streaming = { ...freshStreamingState("s1"), status: "done" };
    state.streams = { s1: state.streaming };
    state.oxloop = { run_id: "r1", session_id: "s1", status: "running" };
    let stamp = new Date(t0 + 10_000).toISOString();
    invokeMock.mockImplementation(async (cmd) => {
      if (cmd === "gateway_request") return gatewaySnapshot(stamp);
      return "{}";
    });
    const { runWatchTick, isRunStalled } = await import("../state/run-watch.js");

    vi.setSystemTime(t0 + 30_000);
    await runWatchTick();
    vi.setSystemTime(t0 + 30_000 + THRESHOLD_MS + 1_000);
    await runWatchTick();
    expect(isRunStalled()).toBe(true);

    // Fresh server-side activity: the newer stamp advances the clock and the
    // stall clears on the same tick that saw it.
    stamp = new Date(t0 + 30_000 + THRESHOLD_MS + 2_000).toISOString();
    vi.setSystemTime(t0 + 30_000 + THRESHOLD_MS + 2_000);
    await runWatchTick();
    expect(isRunStalled()).toBe(false);
  });
});

describe("a missed terminal frame", () => {
  async function waitingStream(response) {
    const t0 = Date.now();
    vi.useFakeTimers();
    vi.setSystemTime(t0);
    const { freshStreamingState } = await import("../state/streaming.js");
    const stream = { ...freshStreamingState("s1"), status: "thinking" };
    state.streaming = stream;
    invokeMock.mockImplementation(async (_cmd, args) => {
      if (args?.path?.endsWith("/oxloop?detail=false")) return response;
      return { status: 200, body: "{}" };
    });
    vi.setSystemTime(t0 + 45_000);
    return stream;
  }

  it("clears the model wait before the stall threshold when the gateway reports no active run", async () => {
    await waitingStream({ status: 200, body: JSON.stringify({ active_run: null, runs: [] }) });
    const { runWatchTick } = await import("../state/run-watch.js");
    const { activeRunActivity } = await import("../render/run-activity.js");
    expect(activeRunActivity("s1")?.label).toBe("Waiting on the model");
    await runWatchTick();
    expect(activeRunActivity("s1")?.label).not.toBe("Waiting on the model");
  });

  it("ignores an idle snapshot that returns after a replacement stream starts", async () => {
    let sendSnapshot;
    const stream = await waitingStream(new Promise((resolve) => { sendSnapshot = resolve; }));
    const { runWatchTick } = await import("../state/run-watch.js");
    const probe = runWatchTick();
    const replacement = { ...stream };
    state.streaming = replacement;
    sendSnapshot({ status: 200, body: JSON.stringify({ active_run: null }) });
    await probe;
    expect(state.streaming).toBe(replacement);
    expect(replacement.finalizing).toBeFalsy();
  });

  it.each([
    ["an active run", gatewaySnapshot(new Date().toISOString())],
    ["an incomplete snapshot", { status: 200, body: "{}" }],
    ["a gateway error", { status: 503, body: JSON.stringify({ active_run: null }) }],
  ])("keeps a quiet stream for %s", async (_reason, response) => {
    const stream = await waitingStream(response);
    const { runWatchTick } = await import("../state/run-watch.js");
    await runWatchTick();
    expect(invokeMock).toHaveBeenCalledWith("gateway_request", expect.objectContaining({
      path: "/api/v1/sessions/s1/oxloop?detail=false",
    }));
    expect(state.streaming).toBe(stream);
    expect(stream.finalizing).toBeFalsy();
  });
});

describe("the stalled-stream orphan probe heals on gateway truth", () => {
  // A swarm-planning run's attached stream went
  // quiet while the RUN kept working (its events ride the swarm channel,
  // which the clock did not read). Once stalled, the orphan probe only ever
  // asked "is the run still active?" — a yes left the stall latched forever.
  // The probe must read the same snapshot's last_event_at: a run the gateway
  // proves fresh is not stalled, whatever the client channels are doing.
  function liveStreamHarness() {
    return {
      status: 200,
      body: JSON.stringify({
        active_run: { run_id: "r1", session_id: "s1", status: "running", last_event_at: null },
        runs: [],
      }),
    };
  }

  it("clears the stall when the snapshot shows fresh server-side activity", async () => {
    const t0 = Date.now();
    vi.useFakeTimers();
    vi.setSystemTime(t0);
    const { freshStreamingState } = await import("../state/streaming.js");
    const streaming = { ...freshStreamingState("s1"), status: "streaming" };
    state.streaming = streaming;
    state.streams = { s1: streaming };
    state.oxloop = { run_id: "r1", session_id: "s1", status: "running" };
    // The gateway keeps seeing events 30s behind the wall clock — fresh by
    // any threshold reading — while the client stream itself is silent.
    const probeAt = () => t0 + THRESHOLD_MS + 60_000;
    invokeMock.mockImplementation(async (cmd, args) => {
      if (cmd === "gateway_request" && args?.path?.includes("/oxloop")) {
        return gatewaySnapshot(new Date(probeAt() - 30_000).toISOString());
      }
      return gatewaySnapshot({});
    });
    const { runWatchTick, isRunStalled } = await import("../state/run-watch.js");

    vi.setSystemTime(probeAt());
    await runWatchTick();
    expect(isRunStalled()).toBe(false);
    // The view is not abandoned — it RE-ATTACHES. Fresh server truth
    // contradicts the abandonment premise, but keeping the blind stream
    // untouched (the old clock-heal) silenced the stalled flag forever with
    // the view still blind; the fix tears the dead stream down and adopts
    // the live run through the replaying SSE, so the view rejoins the
    // events that prove it alive.
    expect(state.streams.s1).not.toBe(streaming);
    expect(state.streams.s1.attached).toBe(true);
    expect(state.oxloop?.run_id).toBe("r1");
    expect(invokeMock).toHaveBeenCalledWith(
      "stream_oxloop_events",
      expect.objectContaining({
        path: "/api/v1/sessions/s1/oxloop/events?since_seq=0",
      }),
    );
  });

  it("keeps the view and keeps warning when the run is active but server-silent", async () => {
    const t0 = Date.now();
    vi.useFakeTimers();
    vi.setSystemTime(t0);
    const { freshStreamingState } = await import("../state/streaming.js");
    const streaming = { ...freshStreamingState("s1"), status: "streaming" };
    state.streaming = streaming;
    state.streams = { s1: streaming };
    state.oxloop = { run_id: "r1", session_id: "s1", status: "running" };
    // The run itself is silent: its newest event predates the threshold at
    // probe time. The stall warning stays up (honest — the runner aborts a
    // silent provider stream at 10 min), and the view survives: the run is
    // still active, so there is nothing to orphan-tear down.
    const probeAt = () => t0 + THRESHOLD_MS + 60_000;
    invokeMock.mockImplementation(async (cmd, args) => {
      if (cmd === "gateway_request" && args?.path?.includes("/oxloop")) {
        return gatewaySnapshot(new Date(t0 + 10_000).toISOString());
      }
      if (cmd === "gateway_request" && args?.path?.includes("/history")) {
        return { status: 200, body: JSON.stringify({ history: [], history_offset: 0 }) };
      }
      return { status: 200, body: "{}" };
    });
    const { runWatchTick, isRunStalled } = await import("../state/run-watch.js");

    vi.setSystemTime(probeAt());
    await runWatchTick();
    expect(state.streams.s1).toBe(streaming);
    expect(isRunStalled()).toBe(true);
  });
});

describe("swarm and router event feeds prove run activity to the stall clock", () => {
  // Differential: the swarm/router channels carry the run's live deltas (a
  // Big planning streams thinking for minutes), but nothing fed the stall
  // clock from them — the clock read only the snapshot's stamps, so a run
  // visibly streaming work aged into "stuck". An event at t0+30s must hold
  // the stall off at t0+threshold+15s, where the stale-snapshot clock alone
  // would have fired.
  it("a swarm event feed advances the clock past a frozen snapshot stamp", async () => {
    const t0 = Date.now();
    vi.useFakeTimers();
    vi.setSystemTime(t0);
    const { freshStreamingState } = await import("../state/streaming.js");
    state.streaming = { ...freshStreamingState("s1"), status: "done" };
    state.streams = { s1: state.streaming };
    state.oxloop = { run_id: "r1", session_id: "s1", status: "running" };
    state.swarm = { sessionId: "s1", status: "running", seq: 0 };
    const frozenStamp = new Date(t0).toISOString();
    invokeMock.mockImplementation(async (cmd) => {
      if (cmd === "gateway_request") return gatewaySnapshot(frozenStamp);
      return "{}";
    });
    const { runWatchTick, isRunStalled } = await import("../state/run-watch.js");
    const { handleSwarmEvent } = await import("../state/swarm.js");

    vi.setSystemTime(t0 + 30_000);
    handleSwarmEvent({ type: "progress", payload: {} });

    vi.setSystemTime(t0 + THRESHOLD_MS + 15_000);
    await runWatchTick();
    expect(isRunStalled()).toBe(false);
  });

  it("a router event feed advances the clock past a frozen snapshot stamp", async () => {
    const t0 = Date.now();
    vi.useFakeTimers();
    vi.setSystemTime(t0);
    const { freshStreamingState } = await import("../state/streaming.js");
    state.streaming = { ...freshStreamingState("s1"), status: "done" };
    state.streams = { s1: state.streaming };
    state.oxloop = { run_id: "r1", session_id: "s1", status: "running" };
    state.router = { sessionId: "s1", seq: 0 };
    const frozenStamp = new Date(t0).toISOString();
    invokeMock.mockImplementation(async (cmd) => {
      if (cmd === "gateway_request") return gatewaySnapshot(frozenStamp);
      return "{}";
    });
    const { runWatchTick, isRunStalled } = await import("../state/run-watch.js");
    const { handleRouterEvent } = await import("../state/router.js");

    vi.setSystemTime(t0 + 30_000);
    handleRouterEvent({ type: "progress", payload: {} });

    vi.setSystemTime(t0 + THRESHOLD_MS + 15_000);
    await runWatchTick();
    expect(isRunStalled()).toBe(false);
  });
});
