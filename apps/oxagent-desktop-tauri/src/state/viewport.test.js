// The ≤880px viewport contract (state/viewport.js + core.js): below the
// breakpoint the shell's sidebar is a transient overlay drawer, so JS must
// agree with styles.css — the drawer boots closed (it never covers the thread
// on load), and the breakpoint constant matches the CSS media query.

import { describe, it, expect, afterEach, vi } from "vitest";
import { initialSidebarOpen } from "./core.js";
import { NARROW_VIEWPORT_MAX, isNarrowViewport, watchViewportBreakpoint, watchViewportSettledResize } from "./viewport.js";

function setWindowWidth(width) {
  Object.defineProperty(window, "innerWidth", { value: width, configurable: true });
}

// happy-dom doesn't synthesize a resize event from an innerWidth write, but
// the listener under test keys off the event — mirror what a real window does.
function resizeTo(width) {
  setWindowWidth(width);
  window.dispatchEvent(new Event("resize"));
}

afterEach(() => {
  setWindowWidth(1024); // happy-dom default — leave other suites the wide shell
  vi.useRealTimers();
});

describe("isNarrowViewport", () => {
  it("matches the styles.css sidebar breakpoint from the top", () => {
    // The constant IS the contract with the stylesheet's (max-width: 880px).
    expect(NARROW_VIEWPORT_MAX).toBe(880);
  });

  it("reads true at phone width, false at the desktop shell's minimum", () => {
    setWindowWidth(390);
    expect(isNarrowViewport()).toBe(true);
    setWindowWidth(1200);
    expect(isNarrowViewport()).toBe(false);
  });

  it("treats the breakpoint itself as narrow (CSS max-width is inclusive)", () => {
    setWindowWidth(880);
    expect(isNarrowViewport()).toBe(true);
    setWindowWidth(881);
    expect(isNarrowViewport()).toBe(false);
  });
});

describe("initialSidebarOpen — the drawer never boots open", () => {
  it("is closed on a narrow viewport regardless of the stored preference", () => {
    expect(initialSidebarOpen(null, true)).toBe(false);
    expect(initialSidebarOpen("true", true)).toBe(false);
  });

  it("keeps the desktop contract: default open, remembered thereafter", () => {
    expect(initialSidebarOpen(null, false)).toBe(true);
    expect(initialSidebarOpen("true", false)).toBe(true);
    expect(initialSidebarOpen("false", false)).toBe(false);
  });
});

describe("watchViewportBreakpoint", () => {
  it("fires only on crossings, not on every resize", () => {
    resizeTo(1200);
    const crossings = [];
    watchViewportBreakpoint((narrow) => crossings.push(narrow));
    resizeTo(1000);
    resizeTo(390);
    resizeTo(400);
    resizeTo(1200);
    expect(crossings).toEqual([true, false]);
  });
});

describe("watchViewportSettledResize", () => {
  it("fires once after the burst settles, not per resize event", () => {
    vi.useFakeTimers();
    const settled = vi.fn();
    watchViewportSettledResize(settled, 160);
    // A live window drag fires resize continuously; nothing fires mid-burst.
    for (let i = 0; i < 5; i++) {
      resizeTo(1000 + i);
      vi.advanceTimersByTime(100);
    }
    expect(settled).not.toHaveBeenCalled();
    vi.advanceTimersByTime(160);
    expect(settled).toHaveBeenCalledTimes(1);
  });

  it("fires again for a later burst", () => {
    vi.useFakeTimers();
    const settled = vi.fn();
    watchViewportSettledResize(settled, 160);
    resizeTo(1000);
    vi.advanceTimersByTime(160);
    resizeTo(900);
    vi.advanceTimersByTime(160);
    expect(settled).toHaveBeenCalledTimes(2);
  });
});
