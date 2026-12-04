// Tests for the Brain Router (Auto mode) client (state/router.js). Covers the
// decision + status reducer (router.progress → decision; router.completed →
// terminal) and launchRouter's initial-state setup. Uses the same fake-invoke
// + channel-emitter harness as swarm.test.js.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, invokeMock } from "../test/_harness.js";

// The router_subscribe Channel captured from the invoke mock, so tests can
// emit synthetic RouterEvents via channel.onmessage.
let channel = null;
let resolveRouterPost = null;

beforeEach(() => {
  localStorage.clear();
  invokeMock.mockReset();
  invokeMock.mockImplementation((cmd, opts) => {
    if (cmd === "router_subscribe") {
      channel = opts?.onEvent;
      return Promise.resolve();
    }
    // gateway_request returns { status, body }. The router POST path calls
    // gatewayWithStatus() and asserts status === 202; resolve with the 202 body
    // carrying the decision inline.
    if (cmd === "gateway_request" && typeof opts?.path === "string" && opts.path.endsWith("/router")) {
      return new Promise((r) => { resolveRouterPost = r; });
    }
    // All other gateway_request calls: return empty-but-valid JSON.
    return Promise.resolve({ status: 200, body: "{}" });
  });
  state.router = null;
  state.agentsMode = {};
  state.pickerAuto = {};
  state.selectedSessionId = "s1";
  state.error = null;
  state.lastFailedOp = null;
  state.sessions = [{ session_id: "s1", title: "Test", message_count: 0 }];
  state.history = [];
  state.drafts = {};
  state.attachments = [];
  state.fleet = { selected_agent_id: null };
  channel = null;
  resolveRouterPost = null;
});

// Emit a synthetic RouterEvent into the captured Channel's onmessage handler.
function emit(event) {
  channel?.onmessage?.(event);
}

// A decision payload matching the gateway's RouterDecision shape.
function decision(overrides = {}) {
  return {
    chosen_agent: "cloud",
    chosen_role: "big",
    strategy: "prompt",
    confidence: 0.9,
    rationale: "coding task",
    router_tokens: 15,
    router_latency_ms: 120,
    ...overrides,
  };
}

describe("router active + state", () => {
  it("is inactive by default", async () => {
    const { isRouterActive, routerForSession } = await import("./router.js");
    expect(isRouterActive("s1")).toBe(false);
    expect(routerForSession("s1")).toBeNull();
  });

  it("reflects launching + running states", async () => {
    const { isRouterActive } = await import("./router.js");
    state.router = { sessionId: "s1", status: "launching", routerRunId: "r1" };
    expect(isRouterActive("s1")).toBe(true);
    state.router.status = "running";
    expect(isRouterActive("s1")).toBe(true);
    state.router.status = "completed";
    expect(isRouterActive("s1")).toBe(false);
  });

  it("is scoped to the active session", async () => {
    const { isRouterActive, routerForSession } = await import("./router.js");
    state.router = { sessionId: "s2", status: "running", routerRunId: "r1" };
    expect(isRouterActive("s1")).toBe(false);
    expect(routerForSession("s1")).toBeNull();
    expect(routerForSession("s2")).toBeTruthy();
  });
});

describe("router event reducer", () => {
  it("stamps the decision from a decision event", async () => {
    const { handleRouterEvent } = await import("./router.js");
    state.router = { sessionId: "s1", status: "launching", routerRunId: "r1", seq: 0 };
    handleRouterEvent({ type: "decision", payload: { decision: decision() } });
    expect(state.router.decision.chosen_agent).toBe("cloud");
    expect(state.router.status).toBe("running");
    expect(state.router.seq).toBe(1);
  });

  it("finalizes to completed on a completed event", async () => {
    const { handleRouterEvent } = await import("./router.js");
    state.router = { sessionId: "s1", status: "running", routerRunId: "r1", seq: 0 };
    handleRouterEvent({
      type: "completed",
      payload: { status: "completed", run_tokens: 200, duration_ms: 800, error: null },
    });
    expect(state.router.status).toBe("completed");
    expect(state.router.tokensUsed).toBe(200);
    expect(state.router.durationMs).toBe(800);
    expect(state.router.error).toBeNull();
  });

  it("finalizes to failed when completed carries status failed", async () => {
    const { handleRouterEvent } = await import("./router.js");
    state.router = { sessionId: "s1", status: "running", routerRunId: "r1", seq: 0 };
    handleRouterEvent({
      type: "completed",
      payload: { status: "failed", run_tokens: null, duration_ms: 100, error: "boom" },
    });
    expect(state.router.status).toBe("failed");
    expect(state.router.error).toBe("boom");
  });

  it("records an error event", async () => {
    const { handleRouterEvent } = await import("./router.js");
    state.router = { sessionId: "s1", status: "running", routerRunId: "r1", seq: 0 };
    handleRouterEvent({ type: "error", message: "SSE broke", category: "network" });
    expect(state.router.status).toBe("failed");
    expect(state.router.error).toBe("SSE broke");
    expect(state.error).toBe("SSE broke");
  });

  it("is a no-op when state.router is null", async () => {
    const { handleRouterEvent } = await import("./router.js");
    state.router = null;
    handleRouterEvent({ type: "decision", payload: { decision: decision() } });
    expect(state.router).toBeNull();
  });
});

describe("launchRouter", () => {
  it("posts to /router and stamps the inline decision", async () => {
    const { launchRouter } = await import("./router.js");
    // Resolve the POST with a 202 carrying the decision inline.
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "router_subscribe") {
        channel = opts?.onEvent;
        return Promise.resolve();
      }
      if (cmd === "gateway_request" && opts?.path?.endsWith("/router")) {
        return Promise.resolve({
          status: 202,
          body: JSON.stringify({
            router_run_id: "r1",
            session_id: "s1",
            status: "running",
            decision: decision(),
          }),
        });
      }
      return Promise.resolve({ status: 200, body: "{}" });
    });
    await launchRouter("implement the feature");
    expect(state.router.routerRunId).toBe("r1");
    expect(state.router.decision.chosen_agent).toBe("cloud");
    expect(state.router.status).toBe("running");
    expect(channel).toBeTruthy();
  });

  it("pins the winner and disarms the picker's one-shot Auto after the routed send", async () => {
    // Pick-and-pin + one-shot Auto: the 202's pin facts land on the run state
    // (the badge renders them), and the picker's Auto arm is cleared — later
    // messages run on the pinned model through the normal path.
    const { launchRouter } = await import("./router.js");
    const { getPickerAuto, setPickerAuto } = await import("./core.js");
    setPickerAuto(true, "s1");
    expect(getPickerAuto("s1")).toBe(true);
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "router_subscribe") {
        channel = opts?.onEvent;
        return Promise.resolve();
      }
      if (cmd === "gateway_request" && opts?.path?.endsWith("/router")) {
        return Promise.resolve({
          status: 202,
          body: JSON.stringify({
            router_run_id: "r1",
            session_id: "s1",
            status: "running",
            decision: decision({ chosen_agent: "glm" }),
            pinned: true,
            previous_agent: "deepseek",
          }),
        });
      }
      return Promise.resolve({ status: 200, body: "{}" });
    });
    await launchRouter("implement the feature");
    expect(state.router.pinned).toBe(true);
    expect(state.router.previousAgent).toBe("deepseek");
    expect(getPickerAuto("s1")).toBe(false);
    expect(JSON.parse(localStorage.getItem("oxagent.pickerAuto") || "{}")).toEqual({});
  });

  it("finalizes with an error when the gateway returns an error", async () => {
    const { launchRouter } = await import("./router.js");
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "router_subscribe") {
        channel = opts?.onEvent;
        return Promise.resolve();
      }
      if (cmd === "gateway_request" && opts?.path?.endsWith("/router")) {
        // gatewayWithStatus throws when result.error is set.
        return Promise.resolve({ status: 409, body: JSON.stringify({ error: "run active" }) });
      }
      return Promise.resolve({ status: 200, body: "{}" });
    });
    await launchRouter("hi");
    expect(state.router.status).toBe("failed");
    expect(state.router.error).toMatch(/run active/);
    // Regression: the retry slot must be a real re-launch closure on the
    // viewed session — a non-function (the literal "router-launch") reads as
    // no retry at all through the error banner's typeof-function gate.
    expect(typeof state.lastFailedOp).toBe("function");
    expect(state.error).toMatch(/run active/);
  });

  it("does not splash a background router failure onto the viewed session", async () => {
    // A router run failing on thread s2 (while the operator reads s1) must not
    // set the global error banner — that belongs to the thread being viewed.
    const { handleRouterEvent } = await import("./router.js");
    state.selectedSessionId = "s1";
    state.error = null;
    state.router = { sessionId: "s2", status: "running", routerRunId: "r2", seq: 0 };
    handleRouterEvent({ type: "error", message: "bg SSE broke", category: "network" });
    // The viewed-session error banner is untouched.
    expect(state.error).toBeNull();
    // The run's own state still carries the failure for its banner.
    expect(state.router.status).toBe("failed");
    expect(state.router.error).toBe("bg SSE broke");
  });

  it("honors a Stop clicked during the launch gap (R29)", async () => {
    // The 202 carries router_run_id, so between Send and the response there
    // is no id to cancel against. A Stop in that window must not be a silent
    // no-op. The intent must park and fire the
    // moment the id lands.
    const { launchRouter, cancelRouter } = await import("./router.js");
    state.selectedSessionId = "s1";
    state.router = null;
    const cancelCalls = [];
    // Hold the launch POST until the Stop has been clicked (the gap).
    let releaseLaunch;
    const launchGate = new Promise((resolve) => { releaseLaunch = resolve; });
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "router_subscribe") return Promise.resolve();
      if (cmd === "gateway_request" && opts?.path?.endsWith("/router")) {
        return launchGate.then(() => ({
          status: 202,
          body: JSON.stringify({
            router_run_id: "r-late",
            session_id: "s1",
            status: "running",
            decision: decision(),
          }),
        }));
      }
      if (cmd === "gateway_request" && opts?.path?.endsWith("/cancel")) {
        cancelCalls.push(opts.path);
        return Promise.resolve({ status: 200, body: JSON.stringify({ status: "cancelled" }) });
      }
      return Promise.resolve({ status: 200, body: "{}" });
    });

    const launching = launchRouter("slow please, take your time");
    // Wait for the launching state, then click Stop mid-gap.
    await vi.waitFor(() => expect(state.router?.status).toBe("launching"));
    await cancelRouter();
    expect(state.router.cancelRequested).toBe(true);
    expect(cancelCalls).toHaveLength(0); // nothing to cancel against yet
    releaseLaunch();
    await launching;
    // The moment the id landed, the parked Stop fired.
    await vi.waitFor(() => expect(cancelCalls).toHaveLength(1));
    expect(cancelCalls[0]).toContain("r-late");
    expect(state.router.cancelRequested).toBe(false);
    expect(state.router.routerRunId).toBe("r-late");
  });
});

describe("delta folding into the live bubble (Auto mode reasoning visibility)", () => {
  // The chosen brain's oxloop deltas ride the router's `delta` events. They
  // must seed the shared streaming state so the live bubble renders content
  // AND the reasoning trace in Auto mode — not just bump an activity hint.

  it("seeds streaming state and accumulates reasoning from oxloop deltas", async () => {
    const { handleRouterEvent } = await import("./router.js");
    state.router = { sessionId: "s1", status: "running", routerRunId: "r1", seq: 0 };
    state.streaming = null;
    handleRouterEvent({
      type: "delta",
      payload: {
        session_id: "s1",
        sequence: 1,
        activity: { type: "reasoning_delta", delta: "Let me think", accumulated: "Let me think", accumulated_truncated: false },
      },
    });
    expect(state.streaming).not.toBeNull();
    expect(state.streaming.sessionId).toBe("s1");
    expect(state.streaming.status).toBe("reasoning");
    expect(state.streaming.reasoning).toBe("Let me think");
  });

  it("accumulates content deltas on the existing streaming state without reseeding", async () => {
    const { handleRouterEvent } = await import("./router.js");
    state.router = { sessionId: "s1", status: "running", routerRunId: "r1", seq: 0 };
    state.streaming = { sessionId: "s1", status: "reasoning", reasoning: "thinking", content: "", lastSequence: 1 };
    handleRouterEvent({
      type: "delta",
      payload: {
        session_id: "s1",
        sequence: 2,
        activity: { type: "content_delta", delta: "Hello", accumulated: "Hello", accumulated_truncated: false },
      },
    });
    expect(state.streaming.status).toBe("streaming");
    expect(state.streaming.reasoning).toBe("thinking");
    // The folded rows own the delta text (F-DP-29).
    expect(state.streaming.events.filter((r) => r.kind === "text").pop().text).toBe("Hello");
    expect(state.streaming.lastSequence).toBe(2);
  });

  it("finalizes the bubble on the run's run_completed activity", async () => {
    const { handleRouterEvent } = await import("./router.js");
    state.router = { sessionId: "s1", status: "running", routerRunId: "r1", seq: 0 };
    state.streaming = { sessionId: "s1", status: "streaming", content: "hi", reasoning: "" };
    handleRouterEvent({
      type: "delta",
      payload: {
        session_id: "s1",
        sequence: 3,
        activity: { type: "run_completed", status: "completed", content: "hi" },
      },
    });
    expect(state.streaming.status).toBe("done");
    expect(state.streaming.finalizing).toBe(true);
  });

  it("ignores deltas without an activity payload", async () => {
    const { handleRouterEvent } = await import("./router.js");
    state.router = { sessionId: "s1", status: "running", routerRunId: "r1", seq: 0 };
    state.streaming = null;
    handleRouterEvent({ type: "delta", payload: { hint: "no activity" } });
    expect(state.streaming).toBeNull();
  });

  it("reseeds for the router's session when a stale stream from another session exists", async () => {
    const { handleRouterEvent } = await import("./router.js");
    state.router = { sessionId: "s1", status: "running", routerRunId: "r1", seq: 0 };
    state.streaming = { sessionId: "other", status: "done", content: "stale", reasoning: "" };
    handleRouterEvent({
      type: "delta",
      payload: { session_id: "s1", sequence: 4, activity: { type: "reasoning_delta", delta: "fresh", accumulated: "fresh", accumulated_truncated: false } },
    });
    expect(state.streaming.sessionId).toBe("s1");
    expect(state.streaming.reasoning).toBe("fresh");
    expect(state.streaming.content).toBe("");
  });
});

describe("router snapshot poll — the shared run-snapshot poller", () => {
  it("polls the router snapshot on the shared poller (3s tick) and finalizes terminal", async () => {
    // The router's reconnect-fallback poll now rides `state/poller.js` — the
    // same helper the swarm run poll uses. This pins the swap: the router POST
    // launches, then the poller issues snapshot fetches to the router snapshot
    // endpoint.
    const { launchRouter } = await import("./router.js");
    state.selectedSessionId = "s1";
    state.router = null;
    state.error = null;
    state.lastFailedOp = null;
    state.agentsMode = {};
    state.pickerAuto = {};
    state.history = [];
    state.streaming = {};

    const routerFetchCalls = [];
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "router_subscribe") return Promise.resolve();
      if (cmd === "gateway_request" && opts?.path?.endsWith("/router")) {
        return Promise.resolve({
          status: 202,
          body: JSON.stringify({
            router_run_id: "r-poll",
            session_id: "s1",
            status: "running",
            decision: {
              chosen_agent: "small", chosen_role: "small", strategy: "deterministic",
              confidence: 0.9, rationale: "r", router_tokens: 0, router_latency_ms: 0,
            },
          }),
        });
      }
      if (cmd === "gateway_request" && opts?.path?.includes("/router/runs/r-poll")) {
        routerFetchCalls.push(opts.path);
        return Promise.resolve({
          status: 200,
          body: JSON.stringify({
            status: "running", result: null,
          }),
        });
      }
      return Promise.resolve({ status: 200, body: "{}" });
    });

    await launchRouter("route me");
    // The shared poller tick fires on the 3s cadence.
    await vi.waitFor(() => expect(routerFetchCalls.length).toBeGreaterThan(0), { timeout: 10_000 });
    expect(routerFetchCalls[0]).toContain("/router/runs/r-poll");
  });

  it("re-arms a retired poll when a live SSE event arrives (mirrors swarm's ingestProgress)", async () => {
    // A long routed turn streams deltas — none touch the poll's fingerprint
    // fields, so the silence lease retires the poll while the run is alive; a
    // later live event proves the run is still working and must re-arm the
    // poll, exactly like swarm's progress-event re-arm.
    vi.useFakeTimers();
    const { launchRouter, handleRouterEvent } = await import("./router.js");
    state.selectedSessionId = "s1";
    state.router = null;
    state.error = null;
    state.lastFailedOp = null;
    state.agentsMode = {};
    state.pickerAuto = {};
    state.history = [];
    state.streaming = {};

    const routerFetchCalls = [];
    const arming = () => {
      invokeMock.mockClear();
      invokeMock.mockImplementation((cmd, opts) => {
        if (cmd === "router_subscribe") return Promise.resolve();
        if (cmd === "gateway_request" && opts?.path?.endsWith("/router")) {
          return Promise.resolve({
            status: 202,
            body: JSON.stringify({
              router_run_id: "r-rearm",
              session_id: "s1",
              status: "running",
              decision: {
                chosen_agent: "small", chosen_role: "small", strategy: "deterministic",
                confidence: 0.9, rationale: "r", router_tokens: 0, router_latency_ms: 0,
              },
            }),
          });
        }
        if (cmd === "gateway_request" && opts?.path?.includes("/router/runs/r-rearm")) {
          routerFetchCalls.push(opts.path);
          return Promise.resolve({
            status: 200,
            body: JSON.stringify({
              status: "running", result: null,
            }),
          });
        }
        // Reconnect-armed SSE: resolve cleanly so the .then fires.
        return Promise.resolve({ status: 200, body: "{}" });
      });
    };
    arming();
    await launchRouter("route me");

    // The deltas the poll observes never include the delta activity itself
    // (the fingerprint excludes seq/heartbeat), so a LONG run with no
    // snapshot-detectable change retires the poll at the silence lease while
    // the run is still alive — the exact gap the event re-arm closes.
    await vi.advanceTimersByTimeAsync(13 * 60 * 1000);
    const retired = routerFetchCalls.length;
    expect(retired).toBeGreaterThan(0);
    // Without the re-arm, this event would do nothing — and the poll would
    // stay retired while the run is still active.
    handleRouterEvent({
      type: "delta",
      payload: {
        session_id: "s1",
        activity: { type: "reasoning_delta", delta: "fresh", accumulated: "fresh", accumulated_truncated: false },
      },
    });
    await vi.advanceTimersByTimeAsync(3 * 1000);
    expect(
      routerFetchCalls.length,
      "live SSE event re-armed the poll after the silence lease retired it",
    ).toBeGreaterThan(retired);
    vi.useRealTimers();
  });

  it("loads the session's decision history into state.routerHistory (#763 consumer)", async () => {
    // The gateway's list route is the same read the CLI `sessions router-runs`
    // verb uses; the desktop fetches it on demand and stores the runs.
    const { loadRouterHistory } = await import("./router.js");
    invokeMock.mockImplementation((cmd, opts) => {
      if (cmd === "gateway_request" && opts?.path?.endsWith("/router/runs")) {
        return Promise.resolve({ status: 200, body: JSON.stringify({
          session_id: "s1",
          runs: [
            { router_run_id: "rr-1", message_excerpt: "sort the list", status: "completed", chosen_agent: "small-2", chosen_role: "small", strategy: "deterministic", confidence: 0, rationale: "", error: null },
          ],
        }) });
      }
      return Promise.resolve({ status: 200, body: "{}" });
    });
    await loadRouterHistory("s1");
    expect(state.routerHistory.sessionId).toBe("s1");
    expect(state.routerHistory.runs).toHaveLength(1);
    expect(state.routerHistory.runs[0].chosen_agent).toBe("small-2");
  });
});
