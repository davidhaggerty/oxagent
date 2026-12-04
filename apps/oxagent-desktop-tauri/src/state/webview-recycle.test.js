// Tests for the webview memory guardian (state/webview-recycle.js): streaming
// churn accumulates across runs, crossing the threshold arms a persisted
// pending recycle, and the fire path respects its vetoes (live stream, draft,
// visibility, pending age) plus the browser no-op.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { invokeMock } from "../test/_harness.js";
import {
  noteStreamStarted,
  noteStreamEnded,
  maybeFireRecycle,
  initWebviewRecycle,
  FOOTPRINT_ARM_BYTES,
  FOOTPRINT_HARD_FIRE_BYTES,
  __resetWebviewRecycleForTests,
  __setClockForTests,
} from "./webview-recycle.js";
import { state } from "../state.js";

// The module only arms/fires under Tauri; present the internals marker the
// webview provides and the browser build lacks.
function beTauri() {
  window.__TAURI_INTERNALS__ = { test: true };
}
function beBrowser() {
  delete window.__TAURI_INTERNALS__;
}

beforeEach(() => {
  invokeMock.mockReset();
  beTauri();
  __resetWebviewRecycleForTests();
  state.drafts = {};
  // The veto check reads the stream MAP — pin the view key so the fixtures'
  // installs and the null teardown below hit the same entry.
  state.selectedSessionId = "s1";
  state.streams = {};
  localStorage.removeItem("oxagent.webviewRecycleArmedAt");
});

describe("churn accumulation", () => {
  it("stays idle below the streaming threshold", () => {
    let t = 1000;
    __setClockForTests(() => t);
    noteStreamStarted();
    t += 599 * 1000;
    noteStreamEnded();
    expect(maybeFireRecycle({ hidden: true })).toBe("idle");
  });

  it("arms after cumulative streaming crosses the threshold, across runs", () => {
    let t = 1000;
    __setClockForTests(() => t);
    noteStreamStarted();
    t += 400 * 1000;
    noteStreamEnded();
    noteStreamStarted();
    t += 300 * 1000;
    noteStreamEnded();
    invokeMock.mockResolvedValue(undefined);
    expect(maybeFireRecycle({ hidden: true })).toBe("fired");
  });

  it("does not fire while the window is visible", () => {
    let t = 1000;
    __setClockForTests(() => t);
    noteStreamStarted();
    t += 700 * 1000;
    noteStreamEnded();
    invokeMock.mockResolvedValue(undefined);
    expect(maybeFireRecycle({ hidden: false })).toBe("idle");
    expect(maybeFireRecycle({ hidden: true })).toBe("fired");
  });

  it("vetoes a live stream and an unsent draft, then fires once clear", () => {
    let t = 1000;
    __setClockForTests(() => t);
    noteStreamStarted();
    t += 700 * 1000;
    noteStreamEnded();
    invokeMock.mockResolvedValue(undefined);
    state.streaming = { sessionId: "s1", status: "streaming" };
    expect(maybeFireRecycle({ hidden: true })).toBe("vetoed");
    state.streaming = null;
    state.drafts.s1 = "still typing";
    expect(maybeFireRecycle({ hidden: true })).toBe("vetoed");
    state.drafts.s1 = "";
    expect(maybeFireRecycle({ hidden: true })).toBe("fired");
  });

  it("fires on a session switch only once the pending age floor is met", () => {
    let t = 1000;
    __setClockForTests(() => t);
    noteStreamStarted();
    t += 700 * 1000;
    noteStreamEnded();
    invokeMock.mockResolvedValue(undefined);
    // Armed at t=7001000; a switch before the 30 min floor stays idle.
    t += 10 * 1000;
    expect(maybeFireRecycle({ sessionSwitched: true, hidden: false })).toBe("idle");
    t += 31 * 60 * 1000;
    expect(maybeFireRecycle({ sessionSwitched: true, hidden: false })).toBe("fired");
  });

  it("clears the armed flag when it fires so the post-reload boot is clean", () => {
    let t = 1000;
    __setClockForTests(() => t);
    noteStreamStarted();
    t += 700 * 1000;
    noteStreamEnded();
    invokeMock.mockResolvedValue(undefined);
    expect(maybeFireRecycle({ hidden: true })).toBe("fired");
    expect(invokeMock).toHaveBeenCalledWith("recycle_web_content_process");
    expect(localStorage.getItem("oxagent.webviewRecycleArmedAt")).toBeNull();
  });

  it("stops retrying after the command rejects", async () => {
    let t = 1000;
    __setClockForTests(() => t);
    noteStreamStarted();
    t += 700 * 1000;
    noteStreamEnded();
    invokeMock.mockRejectedValueOnce(new Error("unsupported"));
    expect(maybeFireRecycle({ hidden: true })).toBe("fired");
    await vi.waitFor(() => expect(invokeMock).toHaveBeenCalled());
    expect(maybeFireRecycle({ hidden: true })).toBe("idle");
  });

  it("never arms in a plain browser build", () => {
    beBrowser();
    noteStreamStarted();
    noteStreamEnded();
    expect(maybeFireRecycle({ hidden: true })).toBe("idle");
    expect(invokeMock).not.toHaveBeenCalled();
  });
});

describe("visibility wiring", () => {
  it("fires the pending recycle when the document goes hidden", async () => {
    let t = 1000;
    __setClockForTests(() => t);
    noteStreamStarted();
    t += 700 * 1000;
    noteStreamEnded();
    invokeMock.mockResolvedValue(undefined);
    initWebviewRecycle();
    Object.defineProperty(document, "visibilityState", { configurable: true, value: "hidden" });
    document.dispatchEvent(new Event("visibilitychange"));
    expect(invokeMock).toHaveBeenCalledWith("recycle_web_content_process");
    Object.defineProperty(document, "visibilityState", { configurable: true, value: "visible" });
  });
});

describe("footprint arm and fire", () => {
  it("stays idle below the arm threshold", () => {
    invokeMock.mockResolvedValue(undefined);
    expect(maybeFireRecycle({ footprintBytes: 1024 ** 3, hidden: true })).toBe("idle");
    expect(localStorage.getItem("oxagent.webviewRecycleArmedAt")).toBeNull();
  });

  it("arms at the arm threshold and fires at the next hidden moment", () => {
    let t = 1000;
    __setClockForTests(() => t);
    invokeMock.mockResolvedValue(undefined);
    expect(maybeFireRecycle({ footprintBytes: FOOTPRINT_ARM_BYTES, hidden: false })).toBe("armed");
    expect(localStorage.getItem("oxagent.webviewRecycleArmedAt")).toBe(String(t));
    expect(invokeMock).not.toHaveBeenCalled();
    expect(maybeFireRecycle({ hidden: true })).toBe("fired");
    expect(invokeMock).toHaveBeenCalledWith("recycle_web_content_process");
  });

  it("fires the hard cap even while the window is visible", () => {
    invokeMock.mockResolvedValue(undefined);
    expect(
      maybeFireRecycle({ footprintBytes: FOOTPRINT_HARD_FIRE_BYTES, hidden: false }),
    ).toBe("fired");
    expect(invokeMock).toHaveBeenCalledWith("recycle_web_content_process");
  });

  it("vetoes the hard cap under a live stream or an unsent draft", () => {
    invokeMock.mockResolvedValue(undefined);
    state.streaming = { sessionId: "s1", status: "streaming" };
    expect(
      maybeFireRecycle({ footprintBytes: FOOTPRINT_HARD_FIRE_BYTES + 1, hidden: true }),
    ).toBe("vetoed");
    state.streaming = null;
    state.drafts.s1 = "still typing";
    expect(
      maybeFireRecycle({ footprintBytes: FOOTPRINT_HARD_FIRE_BYTES + 1, hidden: true }),
    ).toBe("vetoed");
    expect(invokeMock).not.toHaveBeenCalled();
  });

  it("treats a null footprint reading as no signal", () => {
    invokeMock.mockResolvedValue(undefined);
    expect(maybeFireRecycle({ footprintBytes: null, hidden: true })).toBe("idle");
    expect(invokeMock).not.toHaveBeenCalled();
  });

  it("polls the shell for the footprint once armed at boot", async () => {
    vi.useFakeTimers();
    try {
      invokeMock
        .mockResolvedValueOnce(FOOTPRINT_HARD_FIRE_BYTES)
        .mockResolvedValue(undefined);
      initWebviewRecycle();
      vi.advanceTimersByTime(60_000);
      await vi.waitFor(() =>
        expect(invokeMock).toHaveBeenCalledWith("recycle_web_content_process"),
      );
      expect(invokeMock).toHaveBeenCalledWith("webcontent_footprint_bytes");
    } finally {
      vi.useRealTimers();
    }
  });
});
