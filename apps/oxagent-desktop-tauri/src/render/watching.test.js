// The watching chip's wire contract (render/watching.js): while a thread is
// on screen the client heartbeats `POST /api/v1/sessions/:id/view-state`
// every 10s, the response's viewer list (self excluded) is what the header
// chip renders, a changed list re-renders, an unchanged one stays quiet, and
// leaving the thread stops the beats. The gateway lapses a silent viewer
// after its 30s TTL, so there is no goodbye call.

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { invokeMock } from "../test/_harness.js";
import {
  _resetWatchingForTests,
  notifyThreadView,
  setWatchersChangedListener,
  viewerLabel,
  watchingChipHtml,
  watchingViewers,
} from "./watching.js";

function gatewayCall() {
  const calls = invokeMock.mock.calls.filter(([command]) => command === "gateway_request");
  const call = calls.at(-1);
  if (!call) return null;
  const args = call[1];
  return {
    path: args.path,
    method: args.method,
    body: args.body ? JSON.parse(args.body) : null,
  };
}

function beatResponse(viewers) {
  return { status: 200, body: JSON.stringify({ session_id: "s1", ttl_seconds: 30, viewers }) };
}

beforeEach(() => {
  invokeMock.mockReset();
  _resetWatchingForTests();
});

afterEach(() => {
  _resetWatchingForTests();
  vi.useRealTimers();
});

describe("viewerLabel", () => {
  it("reports desktop in the shell and phone in the browser build", async () => {
    expect(viewerLabel()).toBe("desktop");
    const { installBrowserTransport, _resetInstallForTests } = await import("../web/browser-transport.js");
    try {
      installBrowserTransport();
      expect(viewerLabel()).toBe("phone");
    } finally {
      _resetInstallForTests();
    }
  });
});

describe("the heartbeat loop", () => {
  it("beats at once and every 10s while the thread is on screen, then stops on leave", async () => {
    vi.useFakeTimers();
    invokeMock.mockImplementation(async () => beatResponse([]));
    notifyThreadView("s1");
    await vi.advanceTimersByTimeAsync(0);
    expect(gatewayCall().path).toBe("/api/v1/sessions/s1/view-state");
    expect(gatewayCall().method).toBe("POST");
    expect(gatewayCall().body).toEqual({ viewer: "desktop" });

    await vi.advanceTimersByTimeAsync(10_000);
    const beats = invokeMock.mock.calls.filter(([command]) => command === "gateway_request").length;
    expect(beats).toBe(2);

    // Leaving the thread (or the tab) stops the cadence — the gateway's TTL
    // lapses the viewer on its own.
    notifyThreadView(null);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(invokeMock.mock.calls.filter(([command]) => command === "gateway_request").length).toBe(beats);
  });

  it("moves the loop when the operator switches threads", async () => {
    vi.useFakeTimers();
    invokeMock.mockImplementation(async () => beatResponse([]));
    notifyThreadView("s1");
    await vi.advanceTimersByTimeAsync(0);
    notifyThreadView("s2");
    await vi.advanceTimersByTimeAsync(0);
    expect(gatewayCall().path).toBe("/api/v1/sessions/s2/view-state");
  });

  it("keeps only the current thread's viewers, excluding this client", async () => {
    vi.useFakeTimers();
    invokeMock.mockImplementation(async (command, args) =>
      args.path.includes("s1")
        ? beatResponse([
            { viewer: "desktop" },
            { viewer: "phone", view: "run" },
            { viewer: "tablet" },
          ])
        : beatResponse([]),
    );
    let changes = 0;
    setWatchersChangedListener(() => {
      changes += 1;
    });
    notifyThreadView("s1");
    await vi.advanceTimersByTimeAsync(0);
    expect(watchingViewers("s1")).toEqual([
      { viewer: "phone", view: "run" },
      { viewer: "tablet" },
    ]);
    expect(changes).toBe(1);

    // Another thread's viewers never leak into this one's chip.
    expect(watchingViewers("s9")).toEqual([]);
  });

  it("re-renders only when the viewer list actually changes", async () => {
    vi.useFakeTimers();
    const stable = beatResponse([{ viewer: "phone" }]);
    invokeMock.mockImplementation(async () => stable);
    let changes = 0;
    setWatchersChangedListener(() => {
      changes += 1;
    });
    notifyThreadView("s1");
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(30_000);
    expect(changes).toBe(1);

    // The phone looks away: the next beat notices and re-renders once.
    invokeMock.mockImplementation(async () => beatResponse([]));
    await vi.advanceTimersByTimeAsync(10_000);
    expect(changes).toBe(2);
    expect(watchingViewers("s1")).toEqual([]);
  });

  it("survives a failing gateway — presence is cosmetic", async () => {
    vi.useFakeTimers();
    invokeMock.mockImplementation(async () => {
      throw new Error("gateway down");
    });
    notifyThreadView("s1");
    await vi.advanceTimersByTimeAsync(0);
    expect(watchingViewers("s1")).toEqual([]);
    // The loop keeps trying; it does not die on the first rejection.
    invokeMock.mockImplementation(async () => beatResponse([{ viewer: "phone" }]));
    await vi.advanceTimersByTimeAsync(10_000);
    expect(watchingViewers("s1")).toEqual([{ viewer: "phone" }]);
  });
});

describe("watchingChipHtml", () => {
  it("renders nothing when nobody else is watching", () => {
    expect(watchingChipHtml([])).toBe("");
    expect(watchingChipHtml(null)).toBe("");
  });

  it("names a single viewer with their view tag", () => {
    const chip = watchingChipHtml([{ viewer: "phone", view: "run" }]);
    expect(chip).toContain("watching-chip");
    expect(chip).toContain("phone · run");
  });

  it("collapses multiple viewers to a count", () => {
    const chip = watchingChipHtml([{ viewer: "phone" }, { viewer: "tablet" }]);
    expect(chip).toContain(">2 watching</span>");
  });

  it("escapes viewer labels", () => {
    const chip = watchingChipHtml([{ viewer: "<script>alert(1)</script>" }]);
    expect(chip).not.toContain("<script>");
    expect(chip).toContain("&lt;script&gt;");
  });
});
