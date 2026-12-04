// Session render scope (the fourth rung): a thread-open click used to take
// FOUR full nine-pane renders — setCenterTab's switch, loadSession's loading
// skeleton, the inbox badge's count move, and the click's settling render.
// Only the clicked row, the two nav panes' chrome, and the chat pane moved, so
// the pre-load work now paints the session scope and nothing else. These tests
// pin the DECISIONS (which rung each call takes); the measured per-click paint
// count is the fixture census's job — a unit test cannot see how many panes a
// real render touched.

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { invokeMock, state } from "./_harness.js";
import {
  setRenderCallback,
  setChatRenderCallback,
  setSessionRenderCallback,
  setSidebarRenderCallback,
} from "../state/render-scheduling.js";

const tick = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const historyPath = (id) => `/api/v1/sessions/${id}/history`;

// A generic 200 "{}" gateway: every parser tolerates the empty shape, and the
// tests override the routes whose content matters.
function mockGateway(overrides = {}) {
  invokeMock.mockReset();
  invokeMock.mockImplementation((cmd, args) => {
    if (cmd !== "gateway_request") return Promise.resolve(null);
    const path = String(args?.path || "").split("?")[0];
    const body = overrides[path] !== undefined ? overrides[path] : {};
    return Promise.resolve({ status: 200, body: JSON.stringify(body) });
  });
}

// Registers all four rungs as spies. `full` is what requestRender() calls, so
// it stands for "the whole app was re-diffed".
function registerRungs() {
  const spies = { full: vi.fn(), chat: vi.fn(), session: vi.fn(), sidebar: vi.fn() };
  setRenderCallback(spies.full);
  setChatRenderCallback(spies.chat);
  setSessionRenderCallback(spies.session);
  setSidebarRenderCallback(spies.sidebar);
  return spies;
}

beforeEach(() => {
  state.selectedSessionId = "s1";
  state.centerTab = "chat";
  state.sessions = [{ session_id: "s1", title: "One", updated_at: "2026-08-01T00:00:00Z" }];
  state.history = [];
  state.oxloop = null;
  state.historyLoading = false;
  state.inboxPending = {};
  state.messageQueue = {};
  state.streams = {};
  state.sendingSessions = [];
  localStorage.clear();
});

afterEach(() => {
  setRenderCallback(null);
  setChatRenderCallback(null);
  setSessionRenderCallback(null);
  setSidebarRenderCallback(null);
});

describe("loadSession — the loading paint's scope", () => {
  it("takes the session scope when the caller asks for it, never the full render", async () => {
    mockGateway({ [historyPath("s1")]: { history: [] } });
    const spies = registerRungs();
    const { loadSession } = await import("../api.js");
    await loadSession({ paint: "session" });
    expect(spies.session).toHaveBeenCalledTimes(1);
    expect(spies.full).not.toHaveBeenCalled();
    // The critical wave still lands the transcript through the chat scope.
    expect(spies.chat.mock.calls.length).toBeGreaterThan(0);
  });

  it("defaults to the full render, so a boot's first paint lands every pane", async () => {
    mockGateway({ [historyPath("s1")]: { history: [] } });
    const spies = registerRungs();
    const { loadSession } = await import("../api.js");
    await loadSession();
    expect(spies.full).toHaveBeenCalledTimes(1);
    expect(spies.session).not.toHaveBeenCalled();
  });
});

describe("select-session — one full render per click", () => {
  it("spends its only full render on the settling paint", async () => {
    mockGateway({ [historyPath("s1")]: { history: [] } });
    const spies = registerRungs();
    const { clicks } = await import("../actions/sessions.js");
    // From another center tab, the strict case: switching the destination used
    // to render all nine panes one frame before the skeleton rendered them
    // again.
    state.centerTab = "benchmarks";
    clicks["select-session"]({ target: { dataset: { session: "s1" } } });
    await tick(300);
    // Exactly ONE full render per click: the settling paint that lands the new
    // thread. The tab switch, the loading skeleton, and the badge all took the
    // session scope, and the panel close was a no-op (the panel was closed).
    expect(spies.full).toHaveBeenCalledTimes(1);
    expect(spies.session.mock.calls.length).toBeGreaterThan(0);
    expect(state.centerTab).toBe("chat");
  });
});

describe("inbox badge — a moved count is a session-scope paint", () => {
  it("repaints the session surfaces, not the whole app", async () => {
    mockGateway({
      "/api/v1/sessions/s1/work": { work: { inbox: [{ id: 1, status: "pending" }, { id: 2, status: "pending" }] } },
    });
    const spies = registerRungs();
    const { refreshInboxBadge } = await import("../state/inbox-badge.js");
    await refreshInboxBadge();
    expect(state.inboxPending.s1).toBe(2);
    expect(spies.session).toHaveBeenCalledTimes(1);
    expect(spies.full).not.toHaveBeenCalled();
  });
});

describe("requestSessionRender — degrade outward", () => {
  it("falls back to the full render when no session callback is registered", async () => {
    const spies = registerRungs();
    setSessionRenderCallback(null);
    const { requestSessionRender } = await import("../state/render-scheduling.js");
    expect(requestSessionRender()).toBe(true);
    expect(spies.full).toHaveBeenCalledTimes(1);
    expect(spies.session).not.toHaveBeenCalled();
  });
});