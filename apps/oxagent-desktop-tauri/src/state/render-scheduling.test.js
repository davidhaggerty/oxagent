// Tests for safePaint (per-pane render isolation): one pane's renderer
// throwing must not skip the panes painted after it, must surface a visible
// notification (rate-limited — a burst of ticks may not stack ten identical
// toasts), and must re-arm once the pane paints cleanly again. This is the
// resilience layer behind the "one poisoned payload bricked the whole shell"
// incident: a frozen frame with dead menus and no explanation on screen.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { safePaint, resetPaneFailuresForTest } from "./render-scheduling.js";

beforeEach(() => {
  resetPaneFailuresForTest();
  vi.restoreAllMocks();
});

describe("safePaint", () => {
  it("paints a clean pane and reports success", () => {
    let painted = false;
    expect(safePaint("chat pane", () => { painted = true; })).toBe(true);
    expect(painted).toBe(true);
  });

  it("isolates a throwing pane and still paints the next one", () => {
    const errorSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    const painted = [];
    const boom = () => { throw new Error("poisoned payload"); };
    safePaint("sidebar", boom);
    safePaint("chat pane", () => painted.push("chat"));
    expect(painted).toEqual(["chat"]);
    expect(errorSpy).toHaveBeenCalledTimes(1);
  });

  it("notifies once per burst, not on every failing tick", () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const messages = [];
    const notify = (m) => messages.push(m);
    const boom = () => { throw new Error("x"); };
    for (let i = 0; i < 5; i += 1) safePaint("chat pane", boom, { notify });
    expect(messages.length).toBe(1);
    expect(messages[0]).toMatch(/chat pane/i);
  });

  it("re-arms the notification after the pane recovers", () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const messages = [];
    const notify = (m) => messages.push(m);
    let healthy = false;
    const flaky = () => { if (!healthy) throw new Error("x"); };
    safePaint("footer", flaky, { notify });
    expect(messages.length).toBe(1);
    healthy = true;
    safePaint("footer", flaky, { notify });
    healthy = false;
    safePaint("footer", flaky, { notify });
    expect(messages.length).toBe(2, "a re-broken pane notifies again");
  });

  it("keys the cooldown per pane", () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const messages = [];
    const notify = (m) => messages.push(m);
    const boom = () => { throw new Error("x"); };
    safePaint("sidebar", boom, { notify });
    safePaint("footer", boom, { notify });
    expect(messages.length).toBe(2, "two distinct broken panes each notify");
  });
});
