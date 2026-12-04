// Tests for the floating swarm-activity window (render/swarm-window.js): the
// §6 fix for the expanded banner pushing the composer out of the workspace.
// The window renders the depth (waves, child cards, wave channel) at <body>
// level through the shared float-window chrome; the banner stays compact.

import { describe, it, expect, beforeEach } from "vitest";
import { state, parse } from "../test/_harness.js";
import { swarmActivityWindow, swarmWindowBody, boardPin, handleSwarmBoardScroll } from "./swarm-window.js";
import { swarmBanner } from "./swarm.js";

beforeEach(() => {
  state.floatWindows.swarm.open = false;
  state.swarm = null;
  state.selectedSessionId = "s1";
});

const swarmWithWaves = {
  sessionId: "s1",
  status: "running",
  goal: "build the thing",
  seq: 0,
  waves: {
    "1": {
      waveIndex: 1,
      size: 1,
      children: [
        { childIndex: 1, specialist: "researcher", taskPreview: "investigate", phase: "started", childSessionId: "c1" },
      ],
    },
  },
  board: [{ wave: 0, notes: [{ seq: 1, author: "researcher", at: null, message: "claiming src/auth.ts" }] }],
};

describe("swarmActivityWindow", () => {
  it("renders nothing while closed", () => {
    state.swarm = swarmWithWaves;
    expect(swarmActivityWindow()).toBe("");
  });

  it("renders the chrome with waves, board, and the goal once open", () => {
    state.swarm = swarmWithWaves;
    state.floatWindows.swarm.open = true;
    const node = parse(swarmActivityWindow());
    expect(node.querySelector("#floatWindow-swarm")).not.toBeNull();
    expect(node.querySelector(".swarm-waves")).not.toBeNull();
    expect(node.querySelector(".swarm-board")).not.toBeNull();
    expect(node.querySelector(".swarm-window-goal").textContent).toContain("build the thing");
  });

  it("falls back to the planning row before the first wave", () => {
    state.swarm = { sessionId: "s1", status: "launching", goal: "g", waves: {}, seq: 0, startedAt: Date.now() };
    state.floatWindows.swarm.open = true;
    const node = parse(swarmActivityWindow());
    expect(node.querySelector(".swarm-planning")).not.toBeNull();
    expect(node.textContent).toMatch(/preparing children/i);
  });

  it("shows an empty state with no swarm run", () => {
    state.floatWindows.swarm.open = true;
    const node = parse(swarmActivityWindow());
    expect(node.querySelector(".swarm-window-empty")).not.toBeNull();
  });
});

describe("banner ⇄ window division", () => {
  it("keeps waves and board OUT of the banner even while the window is open", () => {
    state.swarm = swarmWithWaves;
    state.floatWindows.swarm.open = true;
    const banner = parse(swarmBanner());
    expect(banner.querySelector(".swarm-waves")).toBeNull();
    expect(banner.querySelector(".swarm-board")).toBeNull();
    // The window carries them.
    const win = parse(swarmActivityWindow());
    expect(win.querySelector(".swarm-waves")).not.toBeNull();
    expect(win.querySelector(".swarm-board")).not.toBeNull();
  });
});

describe("wave-channel bottom pinning", () => {
  it("releases the pin when scrolled away from the bottom and re-arms near it", () => {
    boardPin.enabled = true;
    // happy-dom has no layout engine — drive the predicate with a stub element.
    const far = { scrollHeight: 2000, scrollTop: 0, clientHeight: 200 };
    handleSwarmBoardScroll(far);
    expect(boardPin.enabled).toBe(false);
    const near = { scrollHeight: 2000, scrollTop: 1900, clientHeight: 200 };
    handleSwarmBoardScroll(near);
    expect(boardPin.enabled).toBe(true);
  });
});


it("shows only the selected thread and renders goal markup as text", () => {
  state.swarm = { ...swarmWithWaves, goal: '<b id="raw-goal">Text</b>' };
  const own = parse(swarmWindowBody());
  expect(own.querySelector("#raw-goal")).toBeNull();
  expect(own.textContent).toContain('<b id="raw-goal">Text</b>');
  state.selectedSessionId = "other";
  expect(swarmWindowBody()).not.toContain("raw-goal");
});
