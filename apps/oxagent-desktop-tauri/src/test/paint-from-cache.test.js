// The paint-from-cache pin (desktop-perf F-DP-2b). A thread-list
// mutation used to be fetch-then-render: the operator stared at the
// pre-mutation panes until the list AND the viewed-history round-trips
// landed, and a background-thread archive/delete re-hydrated the
// viewed thread's history for nothing. The contract now:
//   1. a mutation that hit the viewed thread (or moved the selection)
//      paints from cache through the SESSION rung before the fetches
//      land — never a full render, never after the round-trips;
//   2. a background-thread mutation skips the viewed-history
//      re-hydration entirely: one list fetch, one render.
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invokeMock, state } from "./_harness.js";
import { popPendingConfirm } from "../render.js";
import { setRenderCallback, setSessionRenderCallback } from "../state.js";

const V = { session_id: "V", title: "Viewed", project_root: null };
const B = { session_id: "B", title: "Background", project_root: null };

const gatewayCalls = () =>
  invokeMock.mock.calls.filter(([cmd]) => cmd === "gateway_request");

const paths = () => gatewayCalls().map(([, args]) => String(args?.path || ""));

beforeEach(() => {
  invokeMock.mockReset();
  invokeMock.mockResolvedValue(null);
  state.error = null;
  state.selectedSessionId = null;
  state.sessions = [];
  setRenderCallback(() => {});
  setSessionRenderCallback(() => {});
});

describe("paint-from-cache (F-DP-2b)", () => {
  it("a background-thread archive skips the viewed thread's history re-hydration", async () => {
    const { clicks } = await import("../actions/sessions.js");
    state.info = { workspace: "/ws" };
    state.sessions = [V, B];
    state.selectedSessionId = "V";
    invokeMock.mockImplementation((cmd, args) => {
      if (cmd !== "gateway_request") return Promise.resolve(null);
      const path = String(args?.path || "");
      if (path === "/api/v1/sessions/B/archive") {
        return Promise.resolve({ status: 200, body: JSON.stringify({ ok: true }) });
      }
      if (path === "/api/v1/sessions") {
        return Promise.resolve({ status: 200, body: JSON.stringify({ sessions: [V] }) });
      }
      return Promise.resolve({ status: 200, body: "[]" });
    });

    clicks["archive-session"]?.({ target: { dataset: { session: "B" } } });
    popPendingConfirm()();
    await new Promise((resolve) => setTimeout(resolve, 200));

    // The mutation round-trip and the list refresh both happened…
    expect(paths()).toContain("/api/v1/sessions/B/archive");
    expect(paths().filter((p) => p === "/api/v1/sessions").length).toBeGreaterThan(0);
    // …but nothing re-hydrated the VIEWED thread: no GET touched /V/.
    // (The list GET is exactly /api/v1/sessions — it carries no
    // session segment, so it cannot match this filter.)
    const viewedGets = gatewayCalls().filter(
      ([, args]) =>
        (args?.method || "GET") === "GET" && String(args?.path || "").includes("/V/"),
    );
    expect(viewedGets).toHaveLength(0);
  });

  it("archiving the viewed thread paints the cleared selection from cache, before the fetches land", async () => {
    const { clicks } = await import("../actions/sessions.js");
    const fullRenders = vi.fn();
    const sessionRenders = vi.fn();
    setRenderCallback(fullRenders);
    setSessionRenderCallback(sessionRenders);
    state.info = { workspace: "/ws" };
    state.sessions = [V, B];
    state.selectedSessionId = "V";
    let resolveList;
    const listPending = new Promise((resolve) => {
      resolveList = resolve;
    });
    invokeMock.mockImplementation((cmd, args) => {
      if (cmd !== "gateway_request") return Promise.resolve(null);
      const path = String(args?.path || "");
      if (path === "/api/v1/sessions/V/archive") {
        return Promise.resolve({ status: 200, body: JSON.stringify({ ok: true }) });
      }
      if (path === "/api/v1/sessions") {
        // The list round-trip stays pending until the test releases it.
        return listPending.then(() => ({
          status: 200,
          body: JSON.stringify({ sessions: [V] }),
        }));
      }
      if (path.includes("/V/history")) {
        return Promise.resolve({ status: 200, body: "[]" });
      }
      if (path.includes("/V/oxloop")) {
        return Promise.resolve({
          status: 200,
          body: JSON.stringify({ active_run: null, runs: [] }),
        });
      }
      return Promise.resolve({ status: 200, body: "null" });
    });

    clicks["archive-session"]?.({ target: { dataset: { session: "V" } } });
    popPendingConfirm()();
    // Past the session rung's debounce, with the list fetch STILL
    // pending: the cleared selection has already painted through the
    // session rung — and nothing wider.
    await new Promise((resolve) => setTimeout(resolve, 400));
    expect(sessionRenders).toHaveBeenCalled();
    expect(fullRenders).not.toHaveBeenCalled();
    // The reconcile has not run: the stale list is still in place.
    expect(state.sessions).toContain(B);

    // Release the list; the viewed thread's history re-hydrates (the
    // mutation hit the viewed thread) and the full reconcile lands.
    resolveList();
    await new Promise((resolve) => setTimeout(resolve, 200));
    expect(paths().filter((p) => p.includes("/V/history")).length).toBeGreaterThan(0);
    expect(fullRenders).toHaveBeenCalled();
  });
});
