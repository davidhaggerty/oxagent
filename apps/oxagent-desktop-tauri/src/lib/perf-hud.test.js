// Perf HUD contract tests: the meters are write-only from the render paths
// and read only by the report — these pin the aggregation math (window,
// percentiles, ring cap), the stream event/fold accounting, and the toggle
// surface (element lifecycle + shortcut). happy-dom has no longtask
// PerformanceObserver, which is itself part of the contract: init must not
// throw without it.

import { describe, it, expect, beforeEach } from "vitest";
import {
  notePaint,
  noteStreamActivity,
  noteTranscriptNodes,
  noteFdPressure,
  summarizePaints,
  summarizeLongtasks,
  perfHudReport,
  perfHudVisible,
  togglePerfHud,
  initPerfHud,
  resetPerfMetricsForTest,
} from "./perf-hud.js";

beforeEach(() => {
  resetPerfMetricsForTest();
});

describe("paint meters", () => {
  it("summarizes count, p50, p95 and max over the report window", () => {
    const now = Date.now();
    for (let i = 1; i <= 100; i++) notePaint("transcript", i);
    const s = summarizePaints("transcript", now);
    expect(s.count).toBe(100);
    expect(s.p50).toBe(50); // ceil(0.5·100)=50th sample of 1..100
    expect(s.p95).toBe(95);
    expect(s.max).toBe(100);
  });

  it("drops samples older than the window", () => {
    const now = Date.now();
    notePaint("sidebar", 5);
    // The ring stores wall-clock times — shift "now" past the 60s window.
    const s = summarizePaints("sidebar", now + 61_000);
    expect(s).toBeNull();
  });

  it("caps the per-scope ring so a long session cannot grow it unbounded", () => {
    for (let i = 0; i < 300; i++) notePaint("chat pane", i);
    // 240 kept — the newest ones.
    const s = summarizePaints("chat pane");
    expect(s.count).toBe(240);
    expect(s.max).toBe(299);
  });

  it("ignores malformed scopes and durations", () => {
    notePaint("", 1);
    notePaint(null, 1);
    notePaint("ok", NaN);
    expect(summarizePaints("ok")).toBeNull();
    expect(summarizePaints("")).toBeNull();
  });
});

describe("long tasks", () => {
  it("returns null while no longtask entries have been recorded", () => {
    // summarizeLongtasks reads the ring the PerformanceObserver writes; the
    // observer path has no test seeding surface, so the assertable contract
    // here is the empty-state shape.
    expect(summarizeLongtasks()).toBeNull();
  });
});

describe("stream event accounting", () => {
  it("counts delivered events and folded frames", () => {
    noteStreamActivity(0);
    noteStreamActivity(2);
    noteStreamActivity(3);
    const report = perfHudReport();
    expect(report).toContain("stream 3 events · 63% IPC-folded");
    expect(report).toContain("ev/s");
  });

  it("clamps non-numeric fold counts", () => {
    noteStreamActivity("bogus");
    noteStreamActivity(-5);
    const report = perfHudReport();
    expect(report).toContain("stream 2 events · 0% IPC-folded");
  });
});

describe("report", () => {
  it("lists paint scopes sorted with no-event and no-node placeholders", () => {
    notePaint("sidebar", 3);
    notePaint("chat pane", 2);
    const report = perfHudReport();
    const chatAt = report.indexOf("chat pane");
    const sidebarAt = report.indexOf("sidebar");
    expect(chatAt).toBeGreaterThan(-1);
    expect(sidebarAt).toBeGreaterThan(chatAt);
    expect(report).toContain("longtasks 0");
    expect(report).toContain("#transcript nodes —");
    expect(report).toContain("stream — no events yet");
  });

  it("shows the sampled transcript node count", () => {
    noteTranscriptNodes(18_342);
    noteTranscriptNodes(-3); // rejected — keeps the last good sample
    expect(perfHudReport()).toContain("#transcript nodes 18,342");
  });
});

describe("fd meter", () => {
  it("renders the open/soft/hard reading from the shell command", () => {
    noteFdPressure({ open: 148, soft: 256, hard: 10_240 });
    expect(perfHudReport()).toContain("fds 148 open · soft 256 · hard 10240");
  });

  it("reads an unbounded rlim as unlimited, not a mangled u64", () => {
    // u64 RLIM_INFINITY, as JSON round-trips it into a JS number (the last
    // digits smear) — the meter must never display that smear.
    noteFdPressure({ open: 148, soft: 18_446_744_073_709_552_000, hard: 18_446_744_073_709_552_000 });
    expect(perfHudReport()).toContain("fds 148 open · soft unlimited · hard unlimited");
  });

  it("falls back to the placeholder without a reading or with a malformed one", () => {
    expect(perfHudReport()).toContain("fds —");
    noteFdPressure(null);
    noteFdPressure({ soft: 256 }); // no open count — rejected
    expect(perfHudReport()).toContain("fds —");
  });
});

describe("HUD surface", () => {
  it("is hidden until toggled, then mounts and refreshes", () => {
    expect(perfHudVisible()).toBe(false);
    expect(togglePerfHud()).toBe(true);
    const hud = document.getElementById("perfHud");
    expect(hud).not.toBeNull();
    expect(hud.hidden).toBe(false);
    notePaint("transcript", 4);
    // The 1s tick refreshes only while visible; toggling on refreshes at
    // once, so the just-noted paint is already in the card.
    expect(hud.textContent).toContain("transcript");
    expect(togglePerfHud()).toBe(false);
    expect(hud.hidden).toBe(true);
  });

  it("init installs the Alt+Shift+D shortcut and survives a missing PerformanceObserver", () => {
    expect(() => initPerfHud()).not.toThrow();
    const event = new KeyboardEvent("keydown", {
      key: "d", altKey: true, shiftKey: true, bubbles: true, cancelable: true,
    });
    document.dispatchEvent(event);
    expect(perfHudVisible()).toBe(true);
    expect(event.defaultPrevented).toBe(true);
    // Plain "d" typing must never toggle the card.
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "d", bubbles: true }));
    expect(perfHudVisible()).toBe(true);
    // Leave the HUD off — a visible card would leak into later tests.
    togglePerfHud();
    expect(perfHudVisible()).toBe(false);
  });
});
