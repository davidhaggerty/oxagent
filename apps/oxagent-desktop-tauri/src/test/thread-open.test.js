// Thread-open fast path (performance plan W1): one hydration per click, the
// nine-GET hydration tail collapsed into parallel waves, the transcript
// painting after wave 1, pill-only mirrors deferring past first paint, and a
// mid-load thread switch never clobbering the newer session's state.

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { invokeMock, state } from "./_harness.js";
import { setChatRenderCallback } from "../state/render-scheduling.js";

const tick = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const historyPath = (id) => `/api/v1/sessions/${id}/history`;
const pillPaths = [
  (id) => `/api/v1/sessions/${id}/temperature`,
  (id) => `/api/v1/sessions/${id}/reasoning-effort`,
  (id) => `/api/v1/sessions/${id}/approval-policy`,
  (id) => `/api/v1/sessions/${id}/sandbox`,
  (id) => `/api/v1/sessions/${id}/system-prompt`,
];

// A generic 200 "{}" gateway: every parser tolerates the empty shape, and the
// tests below override specific paths (history) where content matters.
function mockGateway(overrides = {}) {
  invokeMock.mockReset();
  invokeMock.mockImplementation((cmd, args) => {
    if (cmd !== "gateway_request") return Promise.resolve(null);
    // The open path reads `/history?limit=40` (the W2.2 tail window, resized
    // by F-DP-11), so fixtures are keyed by route and the query string is
    // ignored here.
    const path = String(args?.path || "").split("?")[0];
    const override = overrides[path];
    const body = override !== undefined ? override : {};
    return Promise.resolve({ status: 200, body: JSON.stringify(body) });
  });
}

const callsTo = (path) =>
  invokeMock.mock.calls.filter(([, args]) => String(args?.path || "").split("?")[0] === path);

beforeEach(() => {
  state.selectedSessionId = "s1";
  state.streaming = null;
  state.oxloop = null;
  state.error = null;
  state.history = [];
  state.temperatureOverrides = {};
  state.reasoningOverrides = {};
  state.approvalPolicies = {};
  state.fullAccess = {};
  state.planMode = {};
  state.benchmarkMode = {};
  state.messageFeedback = {};
  state.sessions = [{ session_id: "s1", title: "One", updated_at: "2026-08-01T00:00:00Z" }];
  state.gatewaySettings = { background_refresh_seconds: 60 };
  localStorage.clear();
});

afterEach(() => {
  setChatRenderCallback(null);
});

describe("select-session — one hydration per click (W1.1)", () => {
  it("fetches the history exactly once per open", async () => {
    mockGateway({ [historyPath("s1")]: { history: [{ id: 1, role: "user", content: "hi", timestamp: "2026-08-01T00:00:01Z" }] } });
    const { clicks } = await import("../actions/sessions.js");
    clicks["select-session"]({ target: { dataset: { session: "s1" } } });
    await tick(300); // critical wave + the deferred idle fallback
    expect(callsTo(historyPath("s1"))).toHaveLength(1);
  });

  it("fetches each pill override exactly once (deferred wave, no duplicates)", async () => {
    mockGateway({ [historyPath("s1")]: { history: [] } });
    const { clicks } = await import("../actions/sessions.js");
    clicks["select-session"]({ target: { dataset: { session: "s1" } } });
    await tick(300);
    for (const pillPath of pillPaths) {
      expect(callsTo(pillPath("s1"))).toHaveLength(1);
    }
  });
});

describe("loadSession — early transcript paint + deferred pills (W1.2–W1.4)", () => {
  it("paints the chat pane after wave 1, before the pill hydration lands", async () => {
    mockGateway({
      [historyPath("s1")]: { history: [{ id: 1, role: "user", content: "hi", timestamp: "2026-08-01T00:00:01Z" }] },
    });
    const chatPaints = vi.fn();
    setChatRenderCallback(chatPaints);
    const { loadSession } = await import("../api.js");
    const load = loadSession();
    // loadSession resolves only after the critical wave; the chat paint is
    // requested DURING the load (after wave 1 assigns the history).
    await load;
    expect(state.history).toHaveLength(1);
    expect(chatPaints.mock.calls.length).toBeGreaterThan(0);
    await tick(300);
  });

  it("defers pill-only mirrors past the critical path, then applies them", async () => {
    mockGateway({ [historyPath("s1")]: { history: [] } });
    const { loadSession } = await import("../api.js");
    await loadSession();
    // The critical path is done; the pill wave is idle-scheduled (100ms
    // fallback in the test env) — not fired yet, and no mirror written.
    expect(callsTo(`/api/v1/sessions/s1/temperature`)).toHaveLength(0);
    expect(state.temperatureOverrides.s1).toBeUndefined();
    await tick(300);
    expect(callsTo(`/api/v1/sessions/s1/temperature`)).toHaveLength(1);
    // The {} response parses to undefined/null — the mirror exists (written),
    // which is the observable distinction vs the pre-idle state.
    expect("s1" in state.temperatureOverrides).toBe(true);
  });

  it("never applies a switched-away load's history to the newer session", async () => {
    // Session A's history resolves slowly; the operator switches to B first.
    invokeMock.mockReset();
    invokeMock.mockImplementation((cmd, args) => {
      if (cmd !== "gateway_request") return Promise.resolve(null);
      const path = String(args?.path || "").split("?")[0];
      if (path === historyPath("slow")) {
        return new Promise((resolve) =>
          setTimeout(() => resolve({ status: 200, body: JSON.stringify({ history: [{ id: 9, role: "user", content: "from slow session", timestamp: "2026-08-01T00:00:09Z" }] }) }), 40),
        );
      }
      const body = path === historyPath("fast") ? { history: [{ id: 1, role: "user", content: "from fast session", timestamp: "2026-08-01T00:00:01Z" }] } : {};
      return Promise.resolve({ status: 200, body: JSON.stringify(body) });
    });
    const { loadSession } = await import("../api.js");
    state.selectedSessionId = "slow";
    const slowLoad = loadSession();
    state.selectedSessionId = "fast";
    const fastLoad = loadSession();
    await Promise.all([slowLoad, fastLoad]);
    await tick(300);
    expect(state.history).toHaveLength(1);
    expect(state.history[0].content).toBe("from fast session");
  });
});

describe("background refresh hidden suspension (W4.7)", () => {
  it("skips the tick while the document is hidden and catches up on visible", async () => {
    mockGateway({});
    const wasHidden = document.hidden;
    // The 5s floor is the smallest interval the scheduler accepts; drive the
    // timer with fake timers instead of waiting it out.
    state.gatewaySettings = { background_refresh_seconds: 5 };
    const { refreshOnVisible, scheduleBackgroundRefresh } = await import("../api.js");
    const setHidden = (value) => Object.defineProperty(document, "hidden", { configurable: true, get: () => value });
    const sessionListCalls = () => callsTo("/api/v1/sessions").length;
    try {
      vi.useFakeTimers();
      setHidden(true);
      scheduleBackgroundRefresh();
      await vi.advanceTimersByTimeAsync(5_200);
      expect(sessionListCalls()).toBe(0);

      // Returning visible fires exactly one catch-up refresh.
      setHidden(false);
      refreshOnVisible();
      await vi.advanceTimersByTimeAsync(50);
      expect(sessionListCalls()).toBeGreaterThan(0);

      // And the scheduled loop resumes now the document is visible.
      const before = sessionListCalls();
      await vi.advanceTimersByTimeAsync(5_200);
      expect(sessionListCalls()).toBeGreaterThan(before);
    } finally {
      vi.useRealTimers();
      setHidden(wasHidden);
    }
  });
});
