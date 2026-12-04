// Tests for the side-panel state model (state/side-panel.js): the tabbed
// right dock over the SIDE_PANEL_TYPES registry. Covers one-tab-per-type,
// open-order tab lists, close-reveals-next-tab, panel close semantics, and
// the whole-panel float lifecycle.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import { setRenderCallback } from "./render-scheduling.js";
import {
  SIDE_PANEL_TYPES,
  activeSidePanelTab,
  sidePanelTabByType,
  sidePanelVisible,
  openSidePanel,
  openSidePanelTab,
  activateSidePanelTab,
  closeSidePanelTab,
  closeSidePanel,
  floatSidePanel,
  returnSidePanelToDock,
  unsetSidePanelFloat,
} from "./side-panel.js";

beforeEach(() => {
  state.selectedSessionId = "s1";
  state.sidePanel.open = false;
  state.sidePanel.tabs = [];
  state.sidePanel.activeTabId = null;
  state.sidePanel.floating = false;
  state.floatWindows.canvas = { open: false, pinned: false, x: null, y: null, w: 720, h: 560, z: 0 };
});

describe("SIDE_PANEL_TYPES registry", () => {
  it("registers the panel types with renderable icons", () => {
    expect(Object.keys(SIDE_PANEL_TYPES).sort()).toEqual(["canvas", "explorer", "review"]);
    for (const def of Object.values(SIDE_PANEL_TYPES)) {
      expect(def.icon).toBeTruthy();
      expect(def.label).toBeTruthy();
      expect(typeof def.description).toBe("string");
    }
  });

  it("every registered type floats — no dock-only surface left", () => {
    for (const [type, def] of Object.entries(SIDE_PANEL_TYPES)) {
      expect(def.float, `${type} float gate`).toBe(true);
    }
  });

  it("refuses to open an unregistered type", () => {
    expect(openSidePanelTab("conversation")).toBeNull();
    expect(state.sidePanel.open).toBe(false);
    expect(state.sidePanel.tabs).toEqual([]);
  });
});

describe("tab lifecycle", () => {
  it("opens tabs in open order and activates the newest", () => {
    openSidePanelTab("explorer");
    openSidePanelTab("review");
    openSidePanelTab("canvas");
    expect(state.sidePanel.tabs.map((t) => t.type)).toEqual(["explorer", "review", "canvas"]);
    expect(state.sidePanel.activeTabId).toBe("canvas");
    expect(activeSidePanelTab().type).toBe("canvas");
  });

  it("one tab per type: a second open focuses the existing tab", () => {
    openSidePanelTab("canvas");
    openSidePanelTab("review");
    openSidePanelTab("canvas");
    expect(state.sidePanel.tabs.length).toBe(2);
    expect(state.sidePanel.activeTabId).toBe("canvas");
  });

  it("closing a tab reveals the next one; closing the last closes the panel", () => {
    openSidePanelTab("explorer");
    openSidePanelTab("review");
    openSidePanelTab("canvas");
    expect(closeSidePanelTab("canvas")).toBe(true);
    expect(state.sidePanel.activeTabId).toBe("review");
    expect(closeSidePanelTab("review")).toBe(true);
    expect(state.sidePanel.activeTabId).toBe("explorer");
    expect(state.sidePanel.open).toBe(true);
    expect(closeSidePanelTab("explorer")).toBe(true);
    expect(state.sidePanel.open).toBe(false);
    expect(state.sidePanel.activeTabId).toBeNull();
  });

  it("closing a non-active tab keeps the active tab", () => {
    openSidePanelTab("explorer");
    openSidePanelTab("review");
    activateSidePanelTab("explorer");
    closeSidePanelTab("review");
    expect(state.sidePanel.activeTabId).toBe("explorer");
  });

  it("closeSidePanelTab accepts a type as well as an id", () => {
    openSidePanelTab("canvas");
    closeSidePanelTab("canvas");
    expect(state.sidePanel.tabs.length).toBe(0);
  });

  it("closeSidePanel clears the panel regardless of open tabs", () => {
    openSidePanelTab("explorer");
    openSidePanelTab("canvas");
    closeSidePanel();
    expect(state.sidePanel.open).toBe(false);
    expect(state.sidePanel.tabs).toEqual([]);
    expect(sidePanelVisible()).toBe(false);
  });

  it("openSidePanel opens the dock empty — no tab forced, launcher-grid body", () => {
    expect(state.sidePanel.open).toBe(false);
    openSidePanel();
    expect(state.sidePanel.open).toBe(true);
    expect(state.sidePanel.tabs).toEqual([]);
    expect(activeSidePanelTab()).toBeNull();
  });

  it("activateSidePanelTab ignores unknown ids", () => {
    openSidePanelTab("explorer");
    activateSidePanelTab("nope");
    expect(state.sidePanel.activeTabId).toBe("explorer");
  });
});

describe("float", () => {
  it("floating opens the float window and the panel stays visible", () => {
    openSidePanelTab("canvas");
    floatSidePanel();
    expect(state.sidePanel.floating).toBe(true);
    expect(state.floatWindows.canvas.open).toBe(true);
    expect(sidePanelVisible()).toBe(true);
  });

  it("the dock stub's return button and the float close hook both end the float", () => {
    floatSidePanel();
    returnSidePanelToDock();
    expect(state.sidePanel.floating).toBe(false);
    unsetSidePanelFloat();
    expect(state.sidePanel.floating).toBe(false);
    // The float window itself is closed by the generic close paths; the hook
    // only detaches — tabs and panel state survive.
    expect(state.sidePanel.tabs.length).toBe(0);
  });

  it("the float close hook's detach requests a render — the dock must not stay on its stub", () => {
    // The generic close path renders BEFORE the hook runs (the dock still
    // carries floating=true at that moment, so that render paints the stub);
    // the hook's own repaint is what swaps the stub for the docked panel.
    let renders = 0;
    setRenderCallback(() => { renders += 1; });
    try {
      floatSidePanel();
      returnSidePanelToDock();
      const afterReturn = renders;
      expect(afterReturn).toBeGreaterThan(0);
      state.sidePanel.floating = true;
      unsetSidePanelFloat();
      expect(renders).toBe(afterReturn + 1);
    } finally {
      setRenderCallback(null);
    }
  });

  it("a floated panel is visible even with the dock slot toggled off", () => {
    state.sidePanel.floating = true;
    expect(sidePanelVisible()).toBe(true);
  });
});

describe("retired types stay retired", () => {
  it("the Activity tab is gone — runs surface in the transcript + run strip", () => {
    expect(openSidePanelTab("activity")).toBeNull();
    expect(state.sidePanel.open).toBe(false);
    expect(sidePanelTabByType("activity")).toBeNull();
  });
});
