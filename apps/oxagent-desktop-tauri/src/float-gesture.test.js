// Floating-window drag/resize gestures (float-gesture.js): the compositor-only
// transform drag (left/top untouched mid-gesture, rAF-coalesced), the viewport
// gutter clamp, the release-time settle (transform folded into left/top +
// state + persistence + raise), the render deferral while a gesture is live,
// and the no-move click that leaves the first-open CSS anchor alone.

import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { state } from "./test/_harness.js";
import { setRenderCallback, requestRender, maybeRender } from "./state.js";
import { initFloatGesture } from "./float-gesture.js";

initFloatGesture();

// happy-dom defaults to 1024×768; pin them so the gutter-clamp math is exact.
function setViewport(width, height) {
  Object.defineProperty(window, "innerWidth", { value: width, configurable: true });
  Object.defineProperty(window, "innerHeight", { value: height, configurable: true });
}

// pointer events: prefer the real PointerEvent when the environment has it,
// else a MouseEvent with the pointer type (carries clientX the same way).
function fire(el, type, opts = {}) {
  const Ctor = type.startsWith("pointer") && typeof window.PointerEvent === "function"
    ? window.PointerEvent
    : window.MouseEvent;
  el.dispatchEvent(new Ctor(type, { bubbles: true, cancelable: true, ...opts }));
}

const frame = () => new Promise((resolve) => requestAnimationFrame(resolve));

// Minimal float window: geometry stubbed via getBoundingClientRect (happy-dom
// performs no layout), a drag bar, and a resize grip — the same contract the
// real chrome (render/float-window.js) emits.
function makeWindow({ left = 100, top = 80, width = 400, height = 300, closeButton = false } = {}) {
  const win = document.createElement("section");
  win.className = "float-window";
  win.dataset.floatWindow = "command";
  win.style.left = `${left}px`;
  win.style.top = `${top}px`;
  win.style.width = `${width}px`;
  win.style.height = `${height}px`;
  win.getBoundingClientRect = () => ({
    left, top, width, height,
    right: left + width, bottom: top + height,
    x: left, y: top, toJSON() {},
  });
  const bar = document.createElement("header");
  bar.className = "float-window-bar";
  bar.dataset.floatDrag = "";
  win.appendChild(bar);
  if (closeButton) {
    const close = document.createElement("button");
    close.className = "icon";
    close.dataset.action = "float-window-close";
    close.dataset.window = "command";
    win.appendChild(close);
  }
  // The corner grip and the two edge grips, matching what the chrome emits
  // for a surface that opts into resizeEdges (render/float-window.js).
  const grip = document.createElement("span");
  grip.className = "float-window-resize";
  grip.dataset.floatResize = "";
  grip.dataset.floatResizeDir = "se";
  win.appendChild(grip);
  for (const [dir, className] of [["e", "float-window-resize-edge--e"], ["s", "float-window-resize-edge--s"]]) {
    const edge = document.createElement("span");
    edge.className = `float-window-resize-edge ${className}`;
    edge.dataset.floatResize = "";
    edge.dataset.floatResizeDir = dir;
    win.appendChild(edge);
  }
  document.body.appendChild(win);
  return { win, bar, grip };
}

beforeEach(() => {
  setViewport(1024, 768);
  state.floatWindows.command = { open: true, pinned: false };
  localStorage.removeItem("oxagent.floatWindow.command");
});

afterEach(() => {
  setRenderCallback(null);
  // Tests that assert mid-gesture state never release the pointer; close any
  // gesture still open so the render-deferral depth doesn't leak between tests.
  for (const el of [...document.querySelectorAll(".float-window")]) {
    fire(el, "pointerup", { pointerId: 1 });
  }
  for (const el of [...document.querySelectorAll(".float-window")]) el.remove();
});

describe("float-gesture drag", () => {
  it("moves via transform and leaves left/top untouched mid-gesture", async () => {
    const { win, bar } = makeWindow();
    fire(bar, "pointerdown", { clientX: 120, clientY: 100, pointerId: 1 });
    fire(win, "pointermove", { clientX: 220, clientY: 160, pointerId: 1 });
    await frame();
    // (100, 80) + (100, 60) — inside the 1024×768 gutter bounds.
    expect(win.style.transform).toBe("translate3d(100px, 60px, 0)");
    expect(win.style.left).toBe("100px");
    expect(win.style.top).toBe("80px");
    expect(win.classList.contains("float-window--dragging")).toBe(true);
  });

  it("coalesces bursts of pointermove into one geometry write per frame", async () => {
    const { win, bar } = makeWindow();
    fire(bar, "pointerdown", { clientX: 120, clientY: 100, pointerId: 1 });
    for (let i = 1; i <= 10; i++) {
      fire(win, "pointermove", { clientX: 120 + i, clientY: 100 + i, pointerId: 1 });
    }
    await frame();
    // Only the latest pointer position lands (10, 10), and one frame applied it.
    expect(win.style.transform).toBe("translate3d(10px, 10px, 0)");
  });

  it("clamps the drag to the viewport gutter", async () => {
    const { win, bar } = makeWindow();
    fire(bar, "pointerdown", { clientX: 120, clientY: 100, pointerId: 1 });
    fire(win, "pointermove", { clientX: 3000, clientY: 3000, pointerId: 1 });
    await frame();
    // Right/bottom bounds: 1024-400-8 = 616, 768-300-8 = 460.
    expect(win.style.transform).toBe("translate3d(516px, 380px, 0)");
  });

  it("settles the transform into left/top and commits state on release", () => {
    const { win, bar } = makeWindow();
    fire(bar, "pointerdown", { clientX: 120, clientY: 100, pointerId: 1 });
    fire(win, "pointermove", { clientX: 220, clientY: 160, pointerId: 1 });
    fire(win, "pointerup", { clientX: 220, clientY: 160, pointerId: 1 });
    expect(win.style.left).toBe("200px");
    expect(win.style.top).toBe("140px");
    expect(win.style.getPropertyValue("transform")).toBe("");
    expect(win.classList.contains("float-window--dragging")).toBe(false);
    const w = state.floatWindows.command;
    expect(w.x).toBe(200);
    expect(w.y).toBe(140);
    expect(w.w).toBe(400);
    expect(w.h).toBe(300);
    // Persisted for the next boot + raised above its siblings.
    expect(JSON.parse(localStorage.getItem("oxagent.floatWindow.command")).x).toBe(200);
    expect(w.z).toBeGreaterThan(0);
  });

  it("commits even when release lands inside the same frame as the move", () => {
    const { win, bar } = makeWindow();
    fire(bar, "pointerdown", { clientX: 120, clientY: 100, pointerId: 1 });
    fire(win, "pointermove", { clientX: 170, clientY: 130, pointerId: 1 });
    // No rAF tick between move and up — the pending deltas flush synchronously.
    fire(win, "pointerup", { clientX: 170, clientY: 130, pointerId: 1 });
    expect(state.floatWindows.command.x).toBe(150);
    expect(state.floatWindows.command.y).toBe(110);
  });

  it("a minimized capsule drag commits position only — the expanded size survives", () => {
    const { win, bar } = makeWindow();
    // Minimized: state holds the expanded size the next expand restores, and
    // the live rect is the capsule's own box (the section collapses to it).
    state.floatWindows.command.minimized = true;
    state.floatWindows.command.w = 320;
    state.floatWindows.command.h = 380;
    win.getBoundingClientRect = () => ({
      left: 100, top: 80, width: 180, height: 34,
      right: 280, bottom: 114, x: 100, y: 80, toJSON() {},
    });
    fire(bar, "pointerdown", { clientX: 120, clientY: 100, pointerId: 1 });
    fire(win, "pointermove", { clientX: 220, clientY: 160, pointerId: 1 });
    fire(win, "pointerup", { clientX: 220, clientY: 160, pointerId: 1 });
    const w = state.floatWindows.command;
    expect(w.x).toBe(200);
    expect(w.y).toBe(140);
    // The capsule's 180×34 rect never reaches the persisted geometry…
    expect(w.w).toBe(320);
    expect(w.h).toBe(380);
    const persisted = JSON.parse(localStorage.getItem("oxagent.floatWindow.command"));
    expect(persisted.w).toBe(320);
    expect(persisted.h).toBe(380);
  });

  it("leaves the first-open CSS anchor alone on a no-move click", () => {
    const { win, bar } = makeWindow();
    fire(bar, "pointerdown", { clientX: 120, clientY: 100, pointerId: 1 });
    fire(win, "pointerup", { clientX: 120, clientY: 100, pointerId: 1 });
    // The anchor position was never persisted as explicit geometry…
    expect(state.floatWindows.command.x).toBeUndefined();
    expect(state.floatWindows.command.y).toBeUndefined();
    // …but the gesture still cleaned up and raised the window.
    expect(win.style.getPropertyValue("transform")).toBe("");
    expect(win.classList.contains("float-window--dragging")).toBe(false);
    expect(state.floatWindows.command.z).toBeGreaterThan(0);
  });
});

describe("float-gesture resize", () => {
  it("adjusts width/height from the corner grip and commits on release", async () => {
    const { win, grip } = makeWindow();
    fire(grip, "pointerdown", { clientX: 500, clientY: 380, pointerId: 1 });
    fire(win, "pointermove", { clientX: 540, clientY: 400, pointerId: 1 });
    await frame();
    expect(win.style.width).toBe("440px");
    expect(win.style.height).toBe("320px");
    fire(win, "pointerup", { clientX: 540, clientY: 400, pointerId: 1 });
    const w = state.floatWindows.command;
    expect(w.w).toBe(440);
    expect(w.h).toBe(320);
    expect(w.x).toBe(100);
    expect(w.y).toBe(80);
    // Resize never takes the transform path.
    expect(win.style.getPropertyValue("transform")).toBe("");
  });

  it("clamps the resize to the window's configured minimum", async () => {
    const { win, grip } = makeWindow();
    fire(grip, "pointerdown", { clientX: 500, clientY: 380, pointerId: 1 });
    // command: minW 360, minH 280 — 400-260 = 140 floors at 360; 300+90 = 390.
    fire(win, "pointermove", { clientX: 240, clientY: 470, pointerId: 1 });
    await frame();
    expect(win.style.width).toBe("360px");
    expect(win.style.height).toBe("390px");
    fire(win, "pointerup", { clientX: 240, clientY: 470, pointerId: 1 });
    expect(state.floatWindows.command.w).toBe(360);
    expect(state.floatWindows.command.h).toBe(390);
  });

  it("an edge grip drives one axis only — the other holds its start size", async () => {
    const { win } = makeWindow();
    const edge = win.querySelector('[data-float-resize-dir="e"]');
    fire(edge, "pointerdown", { clientX: 500, clientY: 300, pointerId: 1 });
    // A vertical drag on the right edge must not deepen the window.
    fire(win, "pointermove", { clientX: 540, clientY: 380, pointerId: 1 });
    await frame();
    expect(win.style.width).toBe("440px");
    expect(win.style.height).toBe("300px");
    fire(win, "pointerup", { clientX: 540, clientY: 380, pointerId: 1 });
    expect(state.floatWindows.command.w).toBe(440);
    expect(state.floatWindows.command.h).toBe(300);
  });
});

describe("float-gesture on a phone sheet", () => {
  it("refuses the drag — the fitted sheet has nowhere to go, and a commit would clobber the desktop arrangement", () => {
    setViewport(402, 874);
    const { win, bar } = makeWindow();
    fire(bar, "pointerdown", { clientX: 120, clientY: 100, pointerId: 1 });
    fire(win, "pointermove", { clientX: 320, clientY: 600, pointerId: 1 });
    fire(win, "pointerup", { clientX: 320, clientY: 600, pointerId: 1 });
    expect(win.style.getPropertyValue("transform")).toBe("");
    expect(win.style.left).toBe("100px");
    expect(win.classList.contains("float-window--dragging")).toBe(false);
    // No geometry committed or persisted — the arrangement this browser keeps
    // for its desktop window survives a phone touch.
    expect(state.floatWindows.command.x).toBeUndefined();
    expect(state.floatWindows.command.y).toBeUndefined();
    expect(localStorage.getItem("oxagent.floatWindow.command")).toBeNull();
    // Raising still works: two sheets can be open at once and the one touched
    // has to float above its siblings.
    expect(state.floatWindows.command.z).toBeGreaterThan(0);
  });

  it("refuses the resize grip — the box is fitted to the viewport", async () => {
    setViewport(402, 874);
    const { win, grip } = makeWindow();
    fire(grip, "pointerdown", { clientX: 500, clientY: 380, pointerId: 1 });
    fire(win, "pointermove", { clientX: 560, clientY: 420, pointerId: 1 });
    await frame();
    expect(win.style.width).toBe("400px");
    expect(win.style.height).toBe("300px");
    fire(win, "pointerup", { clientX: 560, clientY: 420, pointerId: 1 });
    expect(state.floatWindows.command.w).toBeUndefined();
    expect(state.floatWindows.command.h).toBeUndefined();
  });

  // The one gesture a sheet keeps: an iOS-style pull-down on the bar. Past
  // the threshold it drives the window's own close button (hooks, poll
  // teardown, and persistence ride the same path as a tap); the transform
  // always springs back and no geometry is ever committed.
  it("a pull past the threshold dismisses the sheet through its own close button", async () => {
    setViewport(402, 874);
    const { win, bar } = makeWindow({ closeButton: true });
    let closed = 0;
    win.querySelector('[data-action="float-window-close"]').addEventListener("click", () => { closed += 1; });
    fire(bar, "pointerdown", { clientX: 120, clientY: 100, pointerId: 1 });
    fire(win, "pointermove", { clientX: 120, clientY: 240, pointerId: 1 });
    await frame();
    expect(win.style.transform).toBe("translateY(140px)");
    fire(win, "pointerup", { clientX: 120, clientY: 240, pointerId: 1 });
    expect(win.style.transform).toBe("");
    expect(closed).toBe(1);
    expect(state.floatWindows.command.x).toBeUndefined();
  });

  it("a short pull springs back and keeps the sheet open", async () => {
    setViewport(402, 874);
    const { win, bar } = makeWindow({ closeButton: true });
    let closed = 0;
    win.querySelector('[data-action="float-window-close"]').addEventListener("click", () => { closed += 1; });
    fire(bar, "pointerdown", { clientX: 120, clientY: 100, pointerId: 1 });
    fire(win, "pointermove", { clientX: 120, clientY: 160, pointerId: 1 });
    await frame();
    expect(win.style.transform).toBe("translateY(60px)");
    fire(win, "pointerup", { clientX: 120, clientY: 160, pointerId: 1 });
    expect(win.style.transform).toBe("");
    expect(closed).toBe(0);
  });

  it("a system-cancelled pull never dismisses", async () => {
    setViewport(402, 874);
    const { win, bar } = makeWindow({ closeButton: true });
    let closed = 0;
    win.querySelector('[data-action="float-window-close"]').addEventListener("click", () => { closed += 1; });
    fire(bar, "pointerdown", { clientX: 120, clientY: 100, pointerId: 1 });
    fire(win, "pointermove", { clientX: 120, clientY: 300, pointerId: 1 });
    fire(win, "pointercancel", { clientX: 120, clientY: 300, pointerId: 1 });
    expect(closed).toBe(0);
    expect(win.style.transform).toBe("");
  });
});

describe("float-gesture render deferral", () => {
  it("defers requestRender/maybeRender until the gesture ends", () => {
    const { win, bar } = makeWindow();
    const renders = [];
    setRenderCallback(() => renders.push("full"));
    fire(bar, "pointerdown", { clientX: 120, clientY: 100, pointerId: 1 });
    // Background polls mid-gesture neither render nor mark the signature —
    // the flush render re-checks everything after the geometry commit.
    expect(requestRender()).toBe(false);
    expect(maybeRender(() => renders.push("maybe"))).toBe(false);
    expect(renders).toEqual([]);
    fire(win, "pointerup", { clientX: 120, clientY: 100, pointerId: 1 });
    // The pending render flushes on release (the raise's own requestRender
    // follows it); later renders go through again.
    expect(renders.length).toBeGreaterThanOrEqual(1);
    expect(requestRender()).toBe(true);
  });

  it("re-renders normally again after a pointercancel aborts the gesture", () => {
    const { win, bar } = makeWindow();
    const renders = [];
    setRenderCallback(() => renders.push("full"));
    fire(bar, "pointerdown", { clientX: 120, clientY: 100, pointerId: 1 });
    fire(win, "pointercancel", { clientX: 150, clientY: 110, pointerId: 1 });
    expect(requestRender()).toBe(true);
    // The abort's raise + this explicit call both went straight through.
    expect(renders.length).toBeGreaterThanOrEqual(1);
  });
});
