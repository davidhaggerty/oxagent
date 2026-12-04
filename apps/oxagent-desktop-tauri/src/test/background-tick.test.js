// The background refresh tick's live-run light path (perf-refactor PC-3,
// F-DP-25): while a run is live on the VIEWED thread, the tick refreshes only
// that session's run mirrors — the transcript itself rides the SSE stream,
// and the settings/supporting mirrors don't change mid-run. The full reload
// (history + hydration wave + supporting) stays for the no-live-run case and
// for the return-to-visible catch-up.

import { describe, it, expect, beforeEach, vi } from "vitest";

import { state, invokeMock, chat } from "../test/_harness.js";
import { renderChat } from "../render.js";

const { runBackgroundRefreshTick, refreshAll } = await import("../api.js");

const SESSION = "tick-session";

function gatewayResponse(payload) {
  return { status: 200, body: JSON.stringify(payload) };
}

beforeEach(() => {
  invokeMock.mockReset();
  state.selectedSessionId = SESSION;
  state.loading = false;
  state.streaming = null;
  state.oxloop = null;
  state.goal = null;
  state.sessions = [{ session_id: SESSION, title: "T", active: true }];
});

function mockGateway() {
  invokeMock.mockImplementation((cmd, args) => {
    const path = args?.path ?? "";
    if (path.endsWith("/history")) return Promise.resolve(gatewayResponse({ history: [], history_offset: 0 }));
    if (path.includes("/oxloop")) return Promise.resolve(gatewayResponse({ active_run: { run_id: "r1", session_id: SESSION }, runs: [] }));
    if (path.endsWith("/todos")) return Promise.resolve(gatewayResponse({ todos: [] }));
    if (path.endsWith("/goal")) return Promise.resolve(gatewayResponse({}));
    if (path.endsWith("/objective")) return Promise.resolve(gatewayResponse({}));
    if (path.endsWith("/sessions")) return Promise.resolve(gatewayResponse({ sessions: [{ session_id: SESSION, title: "T", active: true }] }));
    return Promise.resolve(gatewayResponse({}));
  });
}

describe("runBackgroundRefreshTick — the live-run light path (F-DP-25)", () => {
  it("refreshes only the live mirrors while a run streams on the viewed thread", async () => {
    state.streaming = { sessionId: SESSION, status: "streaming" };
    mockGateway();
    await runBackgroundRefreshTick();
    const paths = invokeMock.mock.calls.map(([cmd, args]) => args?.path ?? "");
    // The transcript + hydration wave + supporting fetches are dead weight
    // mid-run: the SSE stream owns the transcript, and the settings mirrors
    // don't change under a live run.
    expect(paths.some((path) => path.includes("/history"))).toBe(false);
    expect(paths.some((path) => path.includes("benchmark-results"))).toBe(false);
    expect(paths.some((path) => path.includes("/skills"))).toBe(false);
    expect(paths.some((path) => path.includes("/objective"))).toBe(false);
    // The run mirrors DO refresh.
    expect(paths.some((path) => path.includes("/oxloop"))).toBe(true);
    expect(paths.some((path) => path.endsWith("/todos"))).toBe(true);
    expect(paths.some((path) => path.endsWith("/goal"))).toBe(true);
    // Whole-tick request budget (the appendix's ≤6 target).
    expect(paths.length).toBeLessThanOrEqual(6);
  });

  it("keeps the full reload when no run is live", async () => {
    mockGateway();
    await runBackgroundRefreshTick();
    const paths = invokeMock.mock.calls.map(([cmd, args]) => args?.path ?? "");
    expect(paths.some((path) => path.includes("/history"))).toBe(true);
    expect(paths.some((path) => path.includes("benchmark-results"))).toBe(true);
  });
});

describe("runBackgroundRefreshTick — the full pass never blanks the transcript", () => {
  // Regression: the background cycle re-ran loadSession() on the viewed
  // thread, and loadSession's pre-fetch historyLoading paint swapped the
  // already-painted transcript for the grey skeleton — with any run live on
  // another thread the cadence drops to 3s, so an empty thread's welcome
  // state flickered away and back on every cycle. The skeleton is the
  // cold-open affordance; a background revalidation must keep the current
  // paint until the fresh history lands.
  it("keeps the painted empty state up while the full pass refetches history", async () => {
    const historyResolvers = [];
    let historyFetches = 0;
    invokeMock.mockImplementation((cmd, args) => {
      const path = args?.path ?? "";
      if (path.includes("/history")) {
        historyFetches += 1;
        return new Promise((resolve) => historyResolvers.push(() => resolve(gatewayResponse({ history: [], history_offset: 0 }))));
      }
      if (path.includes("/oxloop")) return Promise.resolve(gatewayResponse({ active_run: null, runs: [] }));
      if (path.endsWith("/todos")) return Promise.resolve(gatewayResponse({ todos: [] }));
      if (path.endsWith("/goal")) return Promise.resolve(gatewayResponse({}));
      if (path.endsWith("/objective")) return Promise.resolve(gatewayResponse({}));
      if (path.endsWith("/sessions")) return Promise.resolve(gatewayResponse({ sessions: [{ session_id: SESSION, title: "T", active: true }] }));
      return Promise.resolve(gatewayResponse({}));
    });
    state.history = [];
    state.historyLoading = false;
    renderChat();
    expect(chat.querySelector(".empty-transcript")).not.toBeNull();

    const tick = runBackgroundRefreshTick();

    // Mid-flight: wait until the tick's full pass is actually inside
    // loadSession's pending history fetch, then check the pane.
    await vi.waitFor(() => expect(historyFetches).toBeGreaterThan(0));
    renderChat();
    expect(state.historyLoading).toBe(false);
    expect(chat.querySelector(".transcript-skeleton")).toBeNull();
    expect(chat.querySelector(".empty-transcript")).not.toBeNull();

    historyResolvers.splice(0).forEach((resolve) => resolve());
    await tick;
    renderChat();
    expect(chat.querySelector(".empty-transcript")).not.toBeNull();
  });

  it("merges the fresh tail page instead of dropping the backfilled prefix", async () => {
    // Regression: the tick's full pass re-ran loadSession, whose history
    // assignment REPLACED state.history with the fresh tail page — on a
    // backfilled thread that dropped every loaded-older page for a frame,
    // then backfillHistory re-walked them, one collapse per cycle. Parked
    // mid-thread, the reading view swapped content for that frame and the
    // scrollbar thumb bounced with the scrollHeight collapse: the "jerks
    // around a pixel on a refresh interval" reading symptom.
    const row = (id) => ({ id, role: "user", content: `m${id}`, timestamp: "2026-10-01T00:00:00Z" });
    invokeMock.mockImplementation((cmd, args) => {
      const path = args?.path ?? "";
      if (path.includes("/history")) {
        // The gateway always answers with the newest 200-row tail window.
        return Promise.resolve(gatewayResponse({
          history: Array.from({ length: 200 }, (_, i) => row(201 + i)),
          history_offset: 200,
        }));
      }
      if (path.includes("/oxloop")) return Promise.resolve(gatewayResponse({ active_run: null, runs: [] }));
      if (path.endsWith("/todos")) return Promise.resolve(gatewayResponse({ todos: [] }));
      if (path.endsWith("/goal")) return Promise.resolve(gatewayResponse({}));
      if (path.endsWith("/objective")) return Promise.resolve(gatewayResponse({}));
      if (path.endsWith("/sessions")) return Promise.resolve(gatewayResponse({ sessions: [{ session_id: SESSION, title: "T", active: true }] }));
      return Promise.resolve(gatewayResponse({}));
    });
    // The open path already backfilled the whole 400-row thread (prefix 1..200
    // + the tail window 201..400, offset exhausted to 0).
    state.history = Array.from({ length: 400 }, (_, i) => row(i + 1));
    state.historyOffset = 0;
    state.historyLoading = false;

    await runBackgroundRefreshTick();

    expect(state.history.length).toBe(400);
    expect(state.history[0].id).toBe(1);
    expect(state.historyOffset).toBe(0);
    // And the re-walk is not re-armed: no page fetch beyond the one the tick
    // itself made (a re-armed backfill would fetch ?before_id=200).
    const historyPaths = invokeMock.mock.calls.map(([cmd, args]) => args?.path ?? "").filter((p) => p.includes("/history"));
    expect(historyPaths.every((p) => !p.includes("before_id"))).toBe(true);
  });
});

describe("refreshAll — background revalidation never blanks the transcript", () => {
  // Same contract as the tick's full pass, different caller: a BACKGROUND
  // swarm run's terminal refresh calls refreshAll() on the thread the
  // operator is reading. Its loadSession leg must not paint the skeleton
  // over the already-painted transcript while it refetches.
  it("keeps the painted empty state up while refreshAll refetches history", async () => {
    const historyResolvers = [];
    let historyFetches = 0;
    invokeMock.mockImplementation((cmd, args) => {
      const path = args?.path ?? "";
      if (path.includes("/history")) {
        historyFetches += 1;
        return new Promise((resolve) => historyResolvers.push(() => resolve(gatewayResponse({ history: [], history_offset: 0 }))));
      }
      if (path.includes("/oxloop")) return Promise.resolve(gatewayResponse({ active_run: null, runs: [] }));
      if (path.endsWith("/todos")) return Promise.resolve(gatewayResponse({ todos: [] }));
      if (path.endsWith("/goal")) return Promise.resolve(gatewayResponse({}));
      if (path.endsWith("/objective")) return Promise.resolve(gatewayResponse({}));
      if (path.endsWith("/sessions")) return Promise.resolve(gatewayResponse({ sessions: [{ session_id: SESSION, title: "T", active: false }] }));
      return Promise.resolve(gatewayResponse({}));
    });
    state.history = [];
    state.historyLoading = false;
    renderChat();
    expect(chat.querySelector(".empty-transcript")).not.toBeNull();

    const refresh = refreshAll({ skeleton: false });

    await vi.waitFor(() => expect(historyFetches).toBeGreaterThan(0));
    renderChat();
    expect(state.historyLoading).toBe(false);
    expect(chat.querySelector(".transcript-skeleton")).toBeNull();
    expect(chat.querySelector(".empty-transcript")).not.toBeNull();

    historyResolvers.splice(0).forEach((resolve) => resolve());
    await refresh;
    renderChat();
    expect(chat.querySelector(".empty-transcript")).not.toBeNull();
  });
});
