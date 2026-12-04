// Drag-to-sort for the Agents pill's subagent models. The picked order is the
// rotation order the server walks, so what has to hold is not "the DOM looks
// sorted": a drop must produce the right order AND write it to the roster.
// Both paths (pointer drag, keyboard step) go through the same pure `moveWithin`
// so they cannot drift apart.

import { beforeEach, describe, expect, it } from "vitest";
import { invokeMock, state } from "./test/_harness.js";
import { initSubagentReorder, moveWithin } from "./subagent-reorder.js";

// pointer events: prefer the real PointerEvent when the environment has it,
// else a MouseEvent with the pointer type; key events need KeyboardEvent — a
// MouseEvent silently drops the `key`.
function fire(el, type, opts = {}) {
  const Ctor = type.startsWith("key")
    ? window.KeyboardEvent
    : (type.startsWith("pointer") && typeof window.PointerEvent === "function"
      ? window.PointerEvent
      : window.MouseEvent);
  el.dispatchEvent(new Ctor(type, { bubbles: true, cancelable: true, ...opts }));
}

const ROW_H = 28;

/// One row as render/swarm.js emits it: the grip is a sibling of the checkbox
/// label, so pressing it can never toggle the model. Rects are stubbed because
/// the drop index is geometry, and happy-dom lays nothing out.
function row(agentId, index, { picked = true } = {}) {
  const wrapper = document.createElement("div");
  wrapper.className = `subagent-row${picked ? " is-picked" : ""}`;
  wrapper.setAttribute("data-subagent-row", "");
  wrapper.dataset.value = agentId;
  wrapper.getBoundingClientRect = () => ({
    top: index * ROW_H, height: ROW_H, bottom: (index + 1) * ROW_H, left: 0, right: 300, width: 300,
  });
  wrapper.innerHTML = picked
    ? `<button type="button" class="subagent-grip" data-subagent-drag data-value="${agentId}"></button>`
    : `<span class="subagent-grip subagent-grip--empty"></span>`;
  return wrapper;
}

function mount(ids) {
  const list = document.createElement("div");
  list.className = "composer-menu-list--models";
  ids.forEach((agentId, index) => list.appendChild(row(agentId, index)));
  document.body.appendChild(list);
  return list;
}

const gripFor = (agentId) => document.querySelector(`[data-subagent-drag][data-value="${agentId}"]`);
const settle = () => new Promise((resolve) => setTimeout(resolve, 0));
const patchCall = () => invokeMock.mock.calls.find(([cmd]) => cmd === "gateway_request");

beforeEach(() => {
  invokeMock.mockReset();
  // A fake gateway: echo the PATCHed roster back, the way the route answers.
  // Without it the default mock resolves undefined and every write looks like
  // a failure (which api.js turns into a thrown error → rollback).
  invokeMock.mockImplementation(async (command, args) => {
    if (command !== "gateway_request") return undefined;
    const body = args?.body ? JSON.parse(args.body) : {};
    return { status: 200, body: JSON.stringify({ surface: "on", roster: body.roster || {} }) };
  });
  state.selectedSessionId = "s1";
  state.grugRosters = { s1: { surface: "on", roster: { workers: ["alpha", "beta", "gamma"] } } };
  state.toasts = [];
  document.body.innerHTML = "";
  initSubagentReorder();
});

describe("moveWithin — the one place a move is defined", () => {
  it("reads a drop index against the ORIGINAL list, either direction", () => {
    const order = ["a", "b", "c", "d"];
    // A drop slot is an insertion point in the ORIGINAL list: 0..n.
    expect(moveWithin(order, 0, 3)).toEqual(["b", "c", "a", "d"]);
    expect(moveWithin(order, 3, 0)).toEqual(["d", "a", "b", "c"]);
    expect(moveWithin(order, 0, 4)).toEqual(["b", "c", "d", "a"]);
    expect(moveWithin(order, 1, 2)).toEqual(["a", "b", "c", "d"]);
    expect(moveWithin(order, 2, 4)).toEqual(["a", "b", "d", "c"]);
    expect(moveWithin(order, 3, 4)).toEqual(["a", "b", "c", "d"]);
  });

  it("never mutates the order it was handed", () => {
    const order = ["a", "b"];
    moveWithin(order, 0, 2);
    expect(order).toEqual(["a", "b"]);
  });
});

describe("pointer drag", () => {
  it("drops the dragged model past the last row and writes the new order", async () => {
    mount(["alpha", "beta", "gamma"]);
    const grip = gripFor("alpha");
    fire(grip, "pointerdown", { clientY: 4, pointerId: 1 });
    // Below gamma's midpoint (70 of 56..84): the drop lands at the end.
    fire(grip, "pointermove", { clientY: 78, pointerId: 1 });
    fire(grip, "pointerup", { clientY: 78, pointerId: 1 });
    await settle();

    const call = patchCall();
    expect(call[1].path).toBe("/api/v1/sessions/s1/grug-roster");
    expect(JSON.parse(call[1].body)).toEqual({ roster: { workers: ["beta", "gamma", "alpha"] } });
    // The optimistic mirror carries the same order, so the list repaints
    // before the server answers.
    expect(state.grugRosters.s1.roster.workers).toEqual(["beta", "gamma", "alpha"]);
  });

  it("drops above a row when the pointer is in its upper half", async () => {
    mount(["alpha", "beta", "gamma"]);
    const grip = gripFor("gamma");
    fire(grip, "pointerdown", { clientY: 60, pointerId: 1 });
    fire(grip, "pointermove", { clientY: 30, pointerId: 1 });
    fire(grip, "pointerup", { clientY: 30, pointerId: 1 });
    await settle();

    expect(JSON.parse(patchCall()[1].body)).toEqual({ roster: { workers: ["alpha", "gamma", "beta"] } });
  });

  it("a drop back onto its own slot writes nothing", async () => {
    mount(["alpha", "beta", "gamma"]);
    const grip = gripFor("beta");
    fire(grip, "pointerdown", { clientY: 32, pointerId: 1 });
    fire(grip, "pointermove", { clientY: 40, pointerId: 1 });
    fire(grip, "pointerup", { clientY: 40, pointerId: 1 });
    await settle();

    expect(invokeMock.mock.calls).toHaveLength(0);
  });

  it("pointercancel aborts the drag without writing", async () => {
    mount(["alpha", "beta", "gamma"]);
    const grip = gripFor("alpha");
    fire(grip, "pointerdown", { clientY: 4, pointerId: 1 });
    fire(grip, "pointermove", { clientY: 78, pointerId: 1 });
    fire(grip, "pointercancel", { clientY: 78, pointerId: 1 });
    await settle();

    expect(invokeMock.mock.calls).toHaveLength(0);
    expect(document.querySelector(".is-dragging")).toBeNull();
  });

  it("never drags a single pick — a one-model roster has no order to change", async () => {
    state.grugRosters = { s1: { surface: "on", roster: { workers: ["alpha"] } } };
    mount(["alpha"]);
    const grip = gripFor("alpha");
    fire(grip, "pointerdown", { clientY: 4, pointerId: 1 });
    fire(grip, "pointermove", { clientY: 78, pointerId: 1 });
    fire(grip, "pointerup", { clientY: 78, pointerId: 1 });
    await settle();

    expect(invokeMock.mock.calls).toHaveLength(0);
  });
});

describe("keyboard", () => {
  it("steps a model one slot down and writes the order", async () => {
    mount(["alpha", "beta", "gamma"]);
    fire(gripFor("alpha"), "keydown", { key: "ArrowDown" });
    await settle();

    expect(JSON.parse(patchCall()[1].body)).toEqual({ roster: { workers: ["beta", "alpha", "gamma"] } });
  });

  it("steps a model one slot up", async () => {
    mount(["alpha", "beta", "gamma"]);
    fire(gripFor("gamma"), "keydown", { key: "ArrowUp" });
    await settle();

    expect(JSON.parse(patchCall()[1].body)).toEqual({ roster: { workers: ["alpha", "gamma", "beta"] } });
  });

  it("does nothing at the ends of the list", async () => {
    mount(["alpha", "beta", "gamma"]);
    fire(gripFor("alpha"), "keydown", { key: "ArrowUp" });
    fire(gripFor("gamma"), "keydown", { key: "ArrowDown" });
    await settle();

    expect(invokeMock.mock.calls).toHaveLength(0);
  });
});

describe("failure handling", () => {
  it("restores the previous roster when the write fails", async () => {
    mount(["alpha", "beta", "gamma"]);
    invokeMock.mockRejectedValue(new Error("gateway unreachable"));
    fire(gripFor("alpha"), "keydown", { key: "ArrowDown" });
    await settle();
    await settle();

    expect(state.grugRosters.s1.roster.workers).toEqual(["alpha", "beta", "gamma"]);
    expect(state.toasts.length).toBeGreaterThan(0);
  });
});
