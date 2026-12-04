// The side panel's chrome (render/side-panel.js). Render-pure tests: the
// closed dock's edge rail, and the header's division of labour — the tab strip
// owns the add control ("+" riding at its end, and only while a tab is open),
// the panel owns two words (Float / Close), and the launcher menu anchors to
// the header so no tab count and no dock width can push it past the pane's
// `overflow: hidden` edge.

import { describe, it, expect, beforeEach } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { parse, state } from "../test/_harness.js";
import { panelEdgeRailHtml, sidePanelDockHtml, sidePanelFloatWindow } from "./side-panel.js";
import { floatSidePanel, openSidePanelTab } from "../state/side-panel.js";

const SRC = join(import.meta.dirname, "..");

function resetPanelState() {
  state.sidePanel.open = false;
  state.sidePanel.floating = false;
  state.sidePanel.tabs = [];
  state.sidePanel.activeTabId = null;
  state.floatWindows.canvas.open = false;
  state.menuOpen = false;
}

describe("the panel edge rail", () => {
  beforeEach(resetPanelState);

  it("renders while the dock is closed, as the shared toggle action", () => {
    const rail = parse(panelEdgeRailHtml()).querySelector(".panel-edge-rail");
    expect(rail).not.toBeNull();
    expect(rail.dataset.action).toBe("toggle-side-panel");
    // A gesture affordance, not an accessible control — the header toggle
    // stays the keyboard/AT entry point (the #518 naming contract).
    expect(rail.getAttribute("aria-hidden")).toBe("true");
  });

  it("stays gone while the dock is open", () => {
    state.sidePanel.open = true;
    expect(panelEdgeRailHtml()).toBe("");
  });
});

describe("the panel header", () => {
  beforeEach(resetPanelState);

  it("offers the launcher grid — and no add button — while nothing is open", () => {
    state.sidePanel.open = true;
    const dock = parse(sidePanelDockHtml());
    expect(dock.querySelector(".panel-launcher")).not.toBeNull();
    // The grid IS the add affordance at zero tabs; a button beside it put the
    // same three choices on screen twice.
    expect(dock.querySelector('[data-action="toggle-panel-launcher"]')).toBeNull();
  });

  it("rides the add button at the end of the strip once a tab is open", () => {
    openSidePanelTab("review");
    const dock = parse(sidePanelDockHtml());
    const add = dock.querySelector(".panel-tabrow .panel-tab-add");
    expect(add).not.toBeNull();
    expect(add.dataset.action).toBe("toggle-panel-launcher");
    expect(add.getAttribute("aria-expanded")).toBe("false");
    // …and with the grid gone, that "+" is the only way in.
    expect(dock.querySelector(".panel-launcher")).toBeNull();
  });

  // The strip is a group of pressed buttons, not an ARIA tab widget: each chip
  // owns a close button (which a tablist may not own) and the strip has never
  // implemented arrow-key/roving-tabindex navigation. Declaring tablist/tab
  // described keyboard behavior that does not exist; axe flagged the
  // required-children mismatch on the inspector and terminal surfaces.
  it("declares a group of pressed buttons, not a tablist it cannot honour", () => {
    openSidePanelTab("review");
    openSidePanelTab("explorer");
    const dock = parse(sidePanelDockHtml());
    const strip = dock.querySelector(".panel-tabstrip");
    expect(strip.getAttribute("role")).toBe("group");
    expect(strip.getAttribute("aria-label")).toBe("Open panels");
    expect(dock.querySelector('[role="tablist"]')).toBeNull();
    const tabs = [...dock.querySelectorAll(".panel-tab-btn")];
    expect(tabs.map((b) => b.getAttribute("role"))).toEqual([null, null]);
    const pressed = tabs
      .filter((b) => b.getAttribute("aria-pressed") === "true")
      .map((b) => b.dataset.tabId);
    expect(pressed).toEqual([state.sidePanel.activeTabId]);
    expect(dock.querySelectorAll("[aria-selected]").length).toBe(0);
  });

  it("opens the launcher menu from that + with one described row per type", () => {
    openSidePanelTab("review");
    state.menuOpen = "panel-launcher";
    const menu = parse(sidePanelDockHtml()).querySelector(".panel-open-menu");
    expect(menu).not.toBeNull();
    expect([...menu.querySelectorAll("[data-menu-item]")].map((b) => b.dataset.panelType)).toEqual([
      "canvas", "review", "explorer",
    ]);
  });

  it("carries the whole-panel verbs as words, not glyphs", () => {
    openSidePanelTab("review");
    const actions = parse(sidePanelDockHtml()).querySelector(".panel-header-actions");
    expect([...actions.querySelectorAll("button")].map((b) => b.dataset.action)).toEqual([
      "float-panel", "close-side-panel",
    ]);
    expect(actions.textContent.replace(/\s+/g, " ").trim()).toBe("Float Close");
    // No SVG: the icon cluster (an add-a-tab panel, a near-identical float
    // rect, a close ×) read as one control repeated three times beside the
    // tab strip's own ×.
    expect(actions.querySelector("svg")).toBeNull();
  });

  it("keeps Float out of the float window's header — that chrome owns minimize/close", () => {
    openSidePanelTab("review");
    floatSidePanel();
    const float = parse(sidePanelFloatWindow());
    expect(float.querySelector(".panel-header--float .panel-tab-add")).not.toBeNull();
    expect(float.querySelector('[data-action="float-panel"]')).toBeNull();
    expect(float.querySelector('[data-action="close-side-panel"]')).toBeNull();
  });

  it("anchors the launcher menu to the header, inside the dock's edges (styles.css)", () => {
    // Source-pinned: the trigger is 22px wide, so wrapping it in the shared
    // relative `.menu-wrap` would size the sheet against the button and let
    // it run past the pane. The sheet is stretched between the header's own
    // gutters instead — the same place docked and floated.
    const css = readFileSync(join(SRC, "styles.css"), "utf8");
    expect(css).toMatch(/\.panel-tab-add-wrap \{ position: static/);
    expect(css).toMatch(/\.panel-open-menu \{[^}]*left: var\(--space-4\); right: var\(--space-4\);/);
  });
});
