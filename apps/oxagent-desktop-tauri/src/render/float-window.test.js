// Tests for the generic floating-window chrome (render/float-window.js) — the
// "model window" template every non-modal overlay surface (Command Center,
// Context) wraps its body in: title bar (drag surface), pin + close buttons,
// body slot, resize grip, and the geometry/anchor/z-index inline style.
// Pure HTML-string asserts over `state` via the harness DOM parser.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state, parse } from "../test/_harness.js";
import { floatWindowChrome } from "./float-window.js";

const BODY = '<p class="stub">body</p>';

function setWindow(id, patch = {}) {
  state.floatWindows[id] = { open: true, pinned: false, x: null, y: null, w: 0, h: 0, z: 0, ...patch };
}

beforeEach(() => {
  localStorage.clear();
  state.floatWindows.command = { open: false, pinned: false, x: null, y: null, w: 420, h: 480, z: 0 };
  state.floatWindows.context = { open: false, pinned: false, x: null, y: null, w: 340, h: 440, z: 0 };
});

describe("floatWindowChrome", () => {
  it("returns empty markup when the window is closed", () => {
    setWindow("command", { open: false });
    expect(floatWindowChrome({ id: "command", title: "Command Center", body: BODY })).toBe("");
  });

  it("never builds a closed window's body — the body may arrive as a thunk (F-DP-28)", () => {
    setWindow("command", { open: false });
    const body = vi.fn(() => BODY);
    expect(floatWindowChrome({ id: "command", title: "Command Center", body })).toBe("");
    // The eager form built every closed window's panel HTML on every full
    // render; the thunk form must not even be invoked.
    expect(body).not.toHaveBeenCalled();
    setWindow("command", { open: true });
    const html = floatWindowChrome({ id: "command", title: "Command Center", body });
    expect(html).toContain("body");
    expect(body).toHaveBeenCalledTimes(1);
    // A minimized window shows the capsule, not the body — the thunk stays
    // uninvoked there too.
    setWindow("command", { open: true, minimized: true });
    const minimized = floatWindowChrome({ id: "command", title: "Command Center", minimize: true, body });
    expect(minimized).toContain("float-window--minimized");
    expect(body).toHaveBeenCalledTimes(1);
  });

  it("renders the chrome: id, drag bar, pin, close, body, resize grip", () => {
    setWindow("command");
    const node = parse(floatWindowChrome({ id: "command", title: "Command Center", titleIcon: "command", body: BODY }));
    const win = node.querySelector("#floatWindow-command");
    expect(win).not.toBeNull();
    expect(win.getAttribute("role")).toBe("dialog");
    expect(win.getAttribute("aria-modal")).toBe("false");
    expect(win.dataset.floatWindow).toBe("command");
    expect(node.querySelector(".float-window-bar[data-float-drag]")).not.toBeNull();
    expect(node.querySelector(".float-window-title")?.textContent).toContain("Command Center");
    const pin = node.querySelector('[data-action="float-window-pin"]');
    expect(pin.dataset.window).toBe("command");
    expect(pin.getAttribute("aria-pressed")).toBe("false");
    const close = node.querySelector('[data-action="float-window-close"]');
    expect(close.dataset.window).toBe("command");
    expect(close.getAttribute("aria-label")).toBe("Close Command Center");
    expect(node.querySelector(".float-window-body")?.innerHTML).toContain("stub");
    expect(node.querySelector(".float-window-resize[data-float-resize]")).not.toBeNull();
  });

  it("resizeEdges adds the directional grips; the default surface keeps only the corner", () => {
    setWindow("command");
    const plain = parse(floatWindowChrome({ id: "command", title: "Command Center", body: BODY }));
    // The baseline: one corner grip, driving both axes.
    expect(plain.querySelectorAll("[data-float-resize]")).toHaveLength(1);
    expect(plain.querySelector(".float-window-resize").dataset.floatResizeDir).toBe("se");

    const edged = parse(floatWindowChrome({ id: "command", title: "Command Center", body: BODY, resizeEdges: true }));
    const dirs = [...edged.querySelectorAll("[data-float-resize]")].map((el) => el.dataset.floatResizeDir);
    expect(dirs).toEqual(["se", "e", "s"]);
    // Each edge grip names its axis, so the gesture can hold the other one.
    expect(edged.querySelector('[data-float-resize-dir="e"]').getAttribute("aria-label")).toContain("width");
    expect(edged.querySelector('[data-float-resize-dir="s"]').getAttribute("aria-label")).toContain("height");
    // The hover affordance is decorative and must stay out of the a11y tree.
    const grip = edged.querySelector(".float-window-grip");
    expect(grip).not.toBeNull();
    expect(grip.getAttribute("aria-hidden")).toBe("true");
  });

  it("applies persisted geometry as inline style", () => {
    setWindow("command", { x: 123, y: 45, w: 520, h: 600 });
    const node = parse(floatWindowChrome({ id: "command", title: "Command Center", body: BODY }));
    const style = node.querySelector("#floatWindow-command").getAttribute("style");
    expect(style).toContain("left:123px");
    expect(style).toContain("top:45px");
    expect(style).toContain("width:520px");
    expect(style).toContain("height:600px");
  });

  it("falls back to the configured anchor on first open (no persisted geometry)", () => {
    setWindow("context");
    const node = parse(floatWindowChrome({ id: "context", title: "Context", body: BODY }));
    const style = node.querySelector("#floatWindow-context").getAttribute("style");
    // The context window anchors bottom-right (above the composer area); the
    // command window anchors top-right (see FLOAT_WINDOW_CONFIG).
    expect(style).toContain("right:24px");
    expect(style).toContain("bottom:96px");
    setWindow("command");
    const cmdStyle = parse(floatWindowChrome({ id: "command", title: "Command Center", body: BODY }))
      .querySelector("#floatWindow-command").getAttribute("style");
    expect(cmdStyle).toContain("right:24px");
    expect(cmdStyle).toContain("top:24px");
  });

  it("marks the window pinned: class, aria-pressed, pin affordance", () => {
    setWindow("command", { pinned: true });
    const node = parse(floatWindowChrome({ id: "command", title: "Command Center", body: BODY }));
    const win = node.querySelector("#floatWindow-command");
    expect(win.classList.contains("float-window--pinned")).toBe(true);
    const pin = node.querySelector('[data-action="float-window-pin"]');
    expect(pin.getAttribute("aria-pressed")).toBe("true");
    expect(pin.getAttribute("aria-label")).toBe("Unpin Command Center");
  });

  it("applies the raise counter as a z-index above the floor", () => {
    setWindow("context", { z: 3 });
    const style = parse(floatWindowChrome({ id: "context", title: "Context", body: BODY }))
      .querySelector("#floatWindow-context").getAttribute("style");
    expect(style).toContain("z-index:84");
  });

  it("clamps the raise counter below the approval tier — a raised window must never cover the question floater", () => {
    // The counter is monotonic for the whole session; after enough window
    // interactions 81 + z crosses styles.css' 200 critical-prompt tier and
    // the Command Center painted OVER the pending question/approval floater,
    // making the questions untappable. The emit clamps at the last rung
    // below that tier.
    setWindow("command", { z: 500 });
    const style = parse(floatWindowChrome({ id: "command", title: "Command Center", body: BODY }))
      .querySelector("#floatWindow-command").getAttribute("style");
    expect(style).toContain("z-index:189");
    // Sub-ceiling raises are untouched, so raise-to-front keeps working.
    setWindow("context", { z: 30 });
    const ctxStyle = parse(floatWindowChrome({ id: "context", title: "Context", body: BODY }))
      .querySelector("#floatWindow-context").getAttribute("style");
    expect(ctxStyle).toContain("z-index:111");
  });

  it("minimized: keeps the persisted WIDTH (same panel folded down), drops only the height", () => {
    setWindow("command", { x: 40, y: 60, w: 520, h: 600, minimized: true });
    const node = parse(floatWindowChrome({
      id: "command", title: "Command Center", body: BODY,
      minimize: true, capsule: "current item", badge: "2/7",
    }));
    const win = node.querySelector("#floatWindow-command");
    expect(win.classList.contains("float-window--minimized")).toBe(true);
    const style = win.getAttribute("style");
    // Position and width ride along so the capsule reads as the same window
    // at the same place; the height drops (the capsule is content-tall), and
    // the CSS-side box floor must not reappear under the capsule.
    expect(style).toContain("left:40px");
    expect(style).toContain("top:60px");
    expect(style).toContain("width:520px");
    expect(style).not.toContain("height:");
  });

  it("minimized with no persisted width sizes to content", () => {
    setWindow("command", { x: 40, y: 60, w: null, h: 600, minimized: true });
    const node = parse(floatWindowChrome({
      id: "command", title: "Command Center", body: BODY, minimize: true,
    }));
    const style = node.querySelector("#floatWindow-command").getAttribute("style");
    expect(style).not.toContain("width:");
    expect(style).not.toContain("height:");
  });

  it("clamps persisted geometry back on-screen when the viewport shrank (display change)", () => {
    // An arrangement saved on a wide external display restores verbatim
    // left/top pixels; on a narrower laptop viewport the window would open
    // off the right/bottom edge — the drag gesture clamps, but only while
    // dragging, so the restore path must clamp too.
    window.innerWidth = 1024;
    window.innerHeight = 768;
    setWindow("command", { x: 5000, y: 4000, w: 520, h: 600 });
    const node = parse(floatWindowChrome({ id: "command", title: "Command Center", body: BODY }));
    const style = node.querySelector("#floatWindow-command").getAttribute("style");
    expect(style).toContain("left:496px"); // 1024 − 520 − 8 (the shared viewport gutter)
    expect(style).toContain("top:160px"); // 768 − 600 − 8
    // Display-only clamp: the stored arrangement survives for the next display.
    expect(state.floatWindows.command.x).toBe(5000);
    expect(state.floatWindows.command.y).toBe(4000);
  });

  it("keeps in-bounds persisted geometry untouched", () => {
    window.innerWidth = 1024;
    window.innerHeight = 768;
    setWindow("command", { x: 123, y: 45, w: 520, h: 600 });
    const style = parse(floatWindowChrome({ id: "command", title: "Command Center", body: BODY }))
      .querySelector("#floatWindow-command").getAttribute("style");
    expect(style).toContain("left:123px");
    expect(style).toContain("top:45px");
  });

  it("pins a window wider than the viewport to the left gutter", () => {
    window.innerWidth = 1024;
    window.innerHeight = 768;
    setWindow("command", { x: 100, y: 100, w: 2000, h: 600 });
    const style = parse(floatWindowChrome({ id: "command", title: "Command Center", body: BODY }))
      .querySelector("#floatWindow-command").getAttribute("style");
    expect(style).toContain("left:8px");
    expect(style).toContain("top:100px");
  });

  it("clamps a minimized capsule's top with the capsule's own height, not the expanded height", () => {
    window.innerWidth = 1024;
    window.innerHeight = 768;
    setWindow("command", { x: 40, y: 4000, w: 520, h: 600, minimized: true });
    const style = parse(floatWindowChrome({
      id: "command", title: "Command Center", body: BODY,
      minimize: true, capsule: "current item", badge: "2/7",
    })).querySelector("#floatWindow-command").getAttribute("style");
    // The capsule paints ~32px tall; clamping with the expanded height (600)
    // would wrongly hoist a capsule legitimately parked near the bottom.
    expect(style).toContain("top:728px"); // 768 − 32 − 8
    expect(style).toContain("left:40px");
  });
});

// A phone is a sheet viewport: the window IS the viewport, so the box is
// fitted gutter to gutter rather than restoring geometry arranged for a bigger
// display. Restoring it put the Command Center's Pause/Cancel column past the
// right edge of a phone — the operator could see the runs and could not stop
// one.
describe("floatWindowChrome on a phone sheet", () => {
  it("fits the window to the viewport instead of restoring desktop geometry", () => {
    window.innerWidth = 402;
    window.innerHeight = 874;
    setWindow("command", { x: 900, y: 600, w: 520, h: 600 });
    const style = parse(floatWindowChrome({ id: "command", title: "Command Center", body: BODY }))
      .querySelector("#floatWindow-command").getAttribute("style");
    expect(style).toContain("left:max(8px, env(safe-area-inset-left, 0px))");
    expect(style).toContain("top:max(8px, env(safe-area-inset-top, 0px))");
    expect(style).toContain("width:calc(100vw - 16px - env(safe-area-inset-left, 0px) - env(safe-area-inset-right, 0px))");
    expect(style).toContain("max-width:calc(100vw - 16px - env(safe-area-inset-left, 0px) - env(safe-area-inset-right, 0px))");
    // Neither the desktop anchor nor the restored box rides along.
    expect(style).not.toContain("right:24px");
    expect(style).not.toContain("520px");
    expect(style).not.toContain("height:600px");
    // Display-only: the stored arrangement survives for the next display.
    expect(state.floatWindows.command.x).toBe(900);
    expect(state.floatWindows.command.y).toBe(600);
  });

  it("a first-open phone window never falls back to the CSS anchor", () => {
    window.innerWidth = 402;
    window.innerHeight = 874;
    setWindow("command", { w: 520, h: 480 });
    const style = parse(floatWindowChrome({ id: "command", title: "Command Center", body: BODY }))
      .querySelector("#floatWindow-command").getAttribute("style");
    // right:24px + a 520px box is 140px off-screen on a 402px phone.
    expect(style).not.toContain("right:24px");
    expect(style).toContain("width:calc(100vw - 16px - env(safe-area-inset-left, 0px) - env(safe-area-inset-right, 0px))");
  });

  it("keeps the z-order: a raised sheet still floats above its siblings", () => {
    window.innerWidth = 402;
    setWindow("context", { z: 3 });
    const style = parse(floatWindowChrome({ id: "context", title: "Context", body: BODY }))
      .querySelector("#floatWindow-context").getAttribute("style");
    expect(style).toContain("z-index:84");
  });

  it("a minimized capsule keeps its content width — only the overflow cap rides", () => {
    window.innerWidth = 402;
    window.innerHeight = 874;
    setWindow("command", { x: 40, y: 60, w: 520, h: 600, minimized: true });
    const style = parse(floatWindowChrome({
      id: "command", title: "Command Center", body: BODY,
      minimize: true, capsule: "current item", badge: "2/7",
    })).querySelector("#floatWindow-command").getAttribute("style");
    expect(style).toContain("left:max(8px, env(safe-area-inset-left, 0px))");
    expect(style).toContain("top:max(8px, env(safe-area-inset-top, 0px))");
    expect(style).toContain("max-width:calc(100vw - 16px - env(safe-area-inset-left, 0px) - env(safe-area-inset-right, 0px))");
    // The capsule is a status pill, not a panel: it never stretches to the
    // viewport width (the cap above is max-width, not width).
    expect(style).not.toMatch(/(^|;)width:/);
  });

  it("a desktop-width viewport keeps every restored pixel", () => {
    window.innerWidth = 1024;
    window.innerHeight = 768;
    setWindow("command", { x: 123, y: 45, w: 520, h: 600 });
    const style = parse(floatWindowChrome({ id: "command", title: "Command Center", body: BODY }))
      .querySelector("#floatWindow-command").getAttribute("style");
    expect(style).toContain("left:123px");
    expect(style).toContain("top:45px");
    expect(style).toContain("width:520px");
    expect(style).toContain("height:600px");
  });
});
