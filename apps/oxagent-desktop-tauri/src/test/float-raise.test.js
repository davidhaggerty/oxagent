// Float-window stacking pin.
//
// The pointerdown listener that raises a floating window above its siblings
// lives at module scope in src/actions.js. Its `raiseFloatWindow` binding was
// never imported there, so every pointerdown inside a float threw
// `ReferenceError: raiseFloatWindow is not defined` and the raise never ran —
// the stacking contract was dead while the listener read as live. This test
// imports the aggregator for its side effects (the listener), then drives the
// real event path: the raise must move the window's z above its sibling's.
//
// `_harness.js` mounts the shell skeleton the aggregator's module-scope DOM
// wiring binds to (the #modal <dialog> among them) and must be imported first.

import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { state } from "./_harness.js";
import "../actions.js";

const fire = (el, type) => {
  el.dispatchEvent(new Event(type, { bubbles: true, cancelable: true }));
};

// A listener that throws surfaces as an uncaught error, not as a
// dispatchEvent exception — capture it so a dead listener fails the assertion
// with the reason instead of only a stale z.
let listenerErrors = [];
const onError = (event) => listenerErrors.push(event.error ?? event.message);

describe("float-window stacking (pointerdown raise)", () => {
  beforeEach(() => {
    localStorage.clear();
    listenerErrors = [];
    window.addEventListener("error", onError);
    // z starts at 0 for every window (hydration carries pin + geometry only),
    // and raiseFloatWindow assigns from its own monotonic counter — the
    // sibling's untouched 0 is what a raise must beat.
    state.floatWindows.swarm = { open: true, pinned: false, x: 40, y: 40, w: 520, h: 560, z: 0 };
    state.floatWindows.command = { open: true, pinned: false, x: 120, y: 120, w: 520, h: 560, z: 0 };
    document.body.insertAdjacentHTML(
      "beforeend",
      `<div class="float-window" data-float-window="swarm"><span id="swarmBody">swarm</span></div>
       <div class="float-window" data-float-window="command"><span id="commandBody">command</span></div>`,
    );
  });
  afterEach(() => {
    window.removeEventListener("error", onError);
    document.querySelectorAll(".float-window").forEach((el) => el.remove());
    delete state.floatWindows.swarm;
    delete state.floatWindows.command;
  });

  it("raises the window a pointerdown lands in above its siblings", () => {
    fire(document.querySelector("#swarmBody"), "pointerdown");
    expect(listenerErrors).toEqual([]);
    expect(state.floatWindows.swarm.z).toBeGreaterThan(state.floatWindows.command.z);
    // The untouched sibling keeps its stacking value — the raise moves one
    // window, it never re-seats the whole stack.
    expect(state.floatWindows.command.z).toBe(0);
  });

  it("raises again on the next touch, alternating the top window", () => {
    fire(document.querySelector("#swarmBody"), "pointerdown");
    expect(state.floatWindows.swarm.z).toBeGreaterThan(state.floatWindows.command.z);
    fire(document.querySelector("#commandBody"), "pointerdown");
    expect(listenerErrors).toEqual([]);
    expect(state.floatWindows.command.z).toBeGreaterThan(state.floatWindows.swarm.z);
  });

  it("leaves drag/resize handle presses to the gesture's own commit", () => {
    const before = state.floatWindows.swarm.z;
    const handle = document.querySelector("#swarmBody");
    handle.setAttribute("data-float-drag", "");
    fire(handle, "pointerdown");
    expect(listenerErrors).toEqual([]);
    expect(state.floatWindows.swarm.z).toBe(before);
  });
});
