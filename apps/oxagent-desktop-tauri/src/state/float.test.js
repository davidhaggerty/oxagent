// Floating-window registry tests (state/float.js + the state.core hydration):
// the shared open/pin/geometry lifecycle for every non-modal overlay surface.
// Persistence contract: pin + geometry survive (per-window key), the open flag
// never does; the Command Center's legacy single-window key migrates on load.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state } from "../test/_harness.js";
import {
  floatWindowConfig,
  openFloatWindow,
  closeFloatWindow,
  toggleFloatWindow,
  toggleFloatWindowPin,
  toggleFloatWindowMinimized,
  setFloatWindowGeometry,
  raiseFloatWindow,
  topmostUnpinnedFloatWindow,
  unpinnedFloatWindows,
  anyFloatWindowOpen,
} from "./float.js";

beforeEach(() => {
  localStorage.clear();
  state.floatWindows.command = { open: false, pinned: false, x: null, y: null, w: 420, h: 480, z: 0 };
  state.floatWindows.context = { open: false, pinned: false, x: null, y: null, w: 340, h: 440, z: 0 };
});

describe("open/close/toggle", () => {
  it("opens and closes via the generic mutators", () => {
    openFloatWindow("command");
    expect(state.floatWindows.command.open).toBe(true);
    expect(anyFloatWindowOpen()).toBe(true);
    closeFloatWindow("command");
    expect(state.floatWindows.command.open).toBe(false);
    expect(anyFloatWindowOpen()).toBe(false);
  });

  it("toggles", () => {
    toggleFloatWindow("context");
    expect(state.floatWindows.context.open).toBe(true);
    toggleFloatWindow("context");
    expect(state.floatWindows.context.open).toBe(false);
  });

  it("ignores unknown ids", () => {
    expect(() => openFloatWindow("nope")).not.toThrow();
    expect(() => closeFloatWindow("nope")).not.toThrow();
  });
});

describe("pin persistence", () => {
  it("persists pin + minimized + geometry under the per-window key, never the open flag", () => {
    openFloatWindow("command");
    toggleFloatWindowPin("command");
    setFloatWindowGeometry("command", { x: 10, y: 20, w: 500, h: 400 });
    const stored = JSON.parse(localStorage.getItem("oxagent.floatWindow.command"));
    expect(stored).toEqual({ pinned: true, minimized: false, x: 10, y: 20, w: 500, h: 400 });
    // Geometry patches apply partially.
    setFloatWindowGeometry("command", { w: 600 });
    expect(JSON.parse(localStorage.getItem("oxagent.floatWindow.command")).w).toBe(600);
  });

  it("toggles pin back off", () => {
    toggleFloatWindowPin("context");
    toggleFloatWindowPin("context");
    expect(state.floatWindows.context.pinned).toBe(false);
  });

  it("minimize toggles the header-only collapse and persists it", () => {
    openFloatWindow("progress");
    expect(state.floatWindows.progress.minimized).toBe(false);
    toggleFloatWindowMinimized("progress");
    expect(state.floatWindows.progress.minimized).toBe(true);
    expect(JSON.parse(localStorage.getItem("oxagent.floatWindow.progress")).minimized).toBe(true);
    toggleFloatWindowMinimized("progress");
    expect(state.floatWindows.progress.minimized).toBe(false);
    closeFloatWindow("progress");
  });

  it("an open clears a persisted minimize — every opener presents the full window", () => {
    // The persisted capsule state: minimized while closed (survives restarts
    // under oxagent.floatWindow.progress). The openers — the header chip, the
    // goal pill, the composer Goal pill, the todos_updated auto-open — all
    // promise the full window, so the open must clear the collapse, not
    // render the caret capsule.
    toggleFloatWindowMinimized("progress");
    expect(state.floatWindows.progress.minimized).toBe(true);
    openFloatWindow("progress");
    expect(state.floatWindows.progress.minimized).toBe(false);
    expect(JSON.parse(localStorage.getItem("oxagent.floatWindow.progress")).minimized).toBe(false);
    // The deliberate minimize still works while open, and a later open
    // expands again rather than re-presenting the capsule.
    toggleFloatWindowMinimized("progress");
    expect(state.floatWindows.progress.minimized).toBe(true);
    closeFloatWindow("progress");
    openFloatWindow("progress");
    expect(state.floatWindows.progress.minimized).toBe(false);
    closeFloatWindow("progress");
  });
});

describe("stacking + Escape peel", () => {
  it("raising moves a window to the top of the unpinned peel order", () => {
    openFloatWindow("command");
    openFloatWindow("context");
    expect(topmostUnpinnedFloatWindow()).toBe("context"); // registry order tie-break
    raiseFloatWindow("command");
    expect(topmostUnpinnedFloatWindow()).toBe("command");
    expect(unpinnedFloatWindows()).toEqual(["command", "context"]);
  });

  it("pinned windows never peel: topmost unpinned is null when all are pinned", () => {
    openFloatWindow("command");
    toggleFloatWindowPin("command");
    expect(topmostUnpinnedFloatWindow()).toBeNull();
    expect(unpinnedFloatWindows()).toEqual([]);
  });

  it("raise ignores closed windows", () => {
    raiseFloatWindow("context");
    expect(state.floatWindows.context.z).toBe(0);
  });
});

describe("per-window config", () => {
  it("carries anchor + minimum size per surface, with a safe default", () => {
    // The Command Center's floor is above the generic default: its cards carry
    // a status rail, a headline, and a control row, and below ~360px they stop
    // being readable rather than merely tight.
    expect(floatWindowConfig("command")).toEqual({ anchor: { x: "right:24px", y: "top:24px" }, minW: 360, minH: 280 });
    expect(floatWindowConfig("context").minW).toBe(280);
    expect(floatWindowConfig("nope").minW).toBe(320);
  });
});

describe("state.core hydration", () => {
  it("migrates the Command Center's legacy single-window key on load", async () => {
    // The pre-generic key held the same shape minus z; the per-window key must
    // adopt it (and clear the legacy key) when nothing newer exists.
    localStorage.setItem("oxagent.commandWindow", JSON.stringify({ pinned: true, x: 5, y: 6, w: 700, h: 500 }));
    vi.resetModules();
    await import("../state/core.js");
    const { state: fresh } = await import("../state.js");
    expect(fresh.floatWindows.command).toMatchObject({ open: false, pinned: true, x: 5, y: 6, w: 700, h: 500, z: 0 });
    expect(localStorage.getItem("oxagent.commandWindow")).toBeNull();
  });

  it("per-window key wins over the legacy key", async () => {
    localStorage.setItem("oxagent.commandWindow", JSON.stringify({ pinned: true, x: 1, y: 2, w: 300, h: 300 }));
    localStorage.setItem("oxagent.floatWindow.command", JSON.stringify({ pinned: false, x: 9, y: 9, w: 470, h: 500 }));
    vi.resetModules();
    await import("../state/core.js");
    const { state: fresh } = await import("../state.js");
    expect(fresh.floatWindows.command).toMatchObject({ pinned: false, x: 9, w: 470 });
  });

  // A stored width equal to the PREVIOUS default is "never resized", not a
  // choice: it migrates to the new default so a deliberately thinner window
  // reaches operators whose geometry still carries the old 440. Any other
  // width is a real choice and must survive untouched.
  it("migrates the command window's old-default width, keeps real choices", async () => {
    localStorage.setItem("oxagent.floatWindow.command", JSON.stringify({ x: 1, y: 2, w: 440, h: 500 }));
    localStorage.setItem("oxagent.floatWindow.context", JSON.stringify({ x: 3, y: 4, w: 440, h: 500 }));
    vi.resetModules();
    await import("../state/core.js");
    const { state: fresh } = await import("../state.js");
    expect(fresh.floatWindows.command.w).toBe(400);
    // The migration is the command window's alone — no previousDefaultW was
    // declared for context, so its stored 440 stays.
    expect(fresh.floatWindows.context.w).toBe(440);
  });
});
