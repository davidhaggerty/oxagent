// The collapsed activity rail (cycle: the edge-rail strip removal). The 48px
// rail is the collapsed-state nav: it must offer an explicit way back to the
// 300px sidebar (the old fixed left-edge strip that served this overlapped
// the rail and blocked its buttons). The expand control is a rail item at the
// top with the sidebar-toggle action. Below the ≤880px breakpoint the sidebar
// is an overlay drawer instead of a docked column, and the rail keeps
// rendering — the mobile shell's only nav.

import { afterEach, describe, it, expect, beforeEach } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { state } from "../test/_harness.js";
import { renderActivityRail } from "./nav.js";

beforeEach(() => {
  state.centerTab = "chat";
  state.terminalOpen = false;
});

function setWindowWidth(width) {
  Object.defineProperty(window, "innerWidth", { value: width, configurable: true });
}

afterEach(() => {
  setWindowWidth(1024); // happy-dom default — leave other suites the wide shell
});

describe("collapsed activity rail — sidebar expand", () => {
  function rail() {
    state.sidebarOpen = false;
    renderActivityRail();
    return document.querySelector("#activityRail");
  }

  it("offers an explicit Expand sidebar button at the top of the rail", () => {
    const node = rail();
    const btn = node.querySelector('.activity-rail-item[data-action="toggle-sidebar"]');
    expect(btn).not.toBeNull();
    expect(btn.getAttribute("aria-label")).toBe("Expand sidebar");
    expect(btn.title).toBe("Expand sidebar");
    // It sits FIRST (before the tab icons) so it's the entry point back.
    expect(node.querySelector('[data-action="toggle-sidebar"]')).toBe(
      node.querySelector(".activity-rail-item")
    );
  });

  it("keeps the nav and terminal reachable (nothing covered)", () => {
    const node = rail();
    expect(node.querySelectorAll(".activity-rail-item").length).toBeGreaterThanOrEqual(6);
    expect(node.querySelector('[data-action="center-tab"][data-tab="chat"]')).not.toBeNull();
    expect(node.querySelector('[data-action="center-tab"][data-tab="benchmarks"]')).not.toBeNull();
    expect(node.querySelector('[data-action="toggle-terminal"]')).not.toBeNull();
  });

  it("does not hijack the rail when the sidebar is open (rail hidden)", () => {
    // The rail only regrows in the collapsed state; with the sidebar open it
    // renders empty (the sidebar hosts the same controls).
    state.sidebarOpen = true;
    renderActivityRail();
    expect(document.querySelector("#activityRail").childElementCount).toBe(0);
  });
});

describe("collapsed activity rail — settings menu (F-VIS-15)", () => {
  // The rail's gear is the ONLY route to app settings while collapsed. Its
  // dropdown is rendered by the rail patch, and that patch memoizes on a key
  // that omitted state.menuOpen — so clicking the gear re-rendered everything
  // except the rail, leaving the only menu instance in the hidden sidebar's
  // copy: the icon read as dead.
  it("renders the settings dropdown in the rail as soon as the menu opens", () => {
    state.sidebarOpen = false;
    state.menuOpen = null;
    renderActivityRail();
    const rail = document.querySelector("#activityRail");
    expect(rail.querySelector('[data-action="toggle-menu"][data-menu="app-settings"]')).not.toBeNull();
    expect(rail.querySelector(".overflow-menu")).toBeNull();

    state.menuOpen = "app-settings";
    renderActivityRail();
    const menu = rail.querySelector(".menu-wrap--up .overflow-menu");
    expect(menu).not.toBeNull();
    // The five always-present items (the dev-only Rebuild/Restart Gateway pair
    // is appended only when state.canRebuild is set — see settingsMenuItems).
    expect([...menu.querySelectorAll("[data-menu-item]")].map((b) => b.dataset.action)).toEqual([
      "settings", "providers", "show-skills", "about", "show-shortcuts",
    ]);
    state.menuOpen = null;
  });
});

describe("narrow viewport (≤880px) — the rail is the mobile shell's only nav", () => {
  // The broken mobile sidebar: with the persisted sidebarOpen=true default, the
  // ≤880px CSS force-displayed the rail while the JS emptied it (the
  // rail-empties-when-open contract), leaving a blank dead strip and a thread
  // list reachable by nothing — the sidebar's grid column is pinned to 0 down
  // here. The contract is now viewport-split: below the breakpoint an "open"
  // sidebar is the overlay drawer and the rail renders unconditionally.
  it("renders the rail even while the drawer is open at phone width", () => {
    setWindowWidth(390);
    state.sidebarOpen = true;
    renderActivityRail();
    const node = document.querySelector("#activityRail");
    expect(node.querySelector('[data-action="center-tab"][data-tab="chat"]')).not.toBeNull();
    expect(node.querySelector('[data-action="toggle-sidebar"]')).not.toBeNull();
  });

  it("keeps the desktop contract at the same state (sidebar open → rail empty)", () => {
    setWindowWidth(1200);
    state.sidebarOpen = true;
    renderActivityRail();
    expect(document.querySelector("#activityRail").childElementCount).toBe(0);
  });

  it("regrows and re-empties across a breakpoint crossing (memo key carries the viewport)", () => {
    state.sidebarOpen = true;
    setWindowWidth(1200);
    renderActivityRail();
    expect(document.querySelector("#activityRail").childElementCount).toBe(0);
    setWindowWidth(390);
    renderActivityRail();
    expect(
      document.querySelector("#activityRail").querySelector('[data-action="center-tab"][data-tab="chat"]'),
    ).not.toBeNull();
    // And back — without the viewport in the memo key the wide emptying is
    // skipped and the rail renders doubled-up next to the docked sidebar.
    setWindowWidth(1200);
    renderActivityRail();
    expect(document.querySelector("#activityRail").childElementCount).toBe(0);
  });
});

describe("≤880px sidebar drawer — CSS contract", () => {
  // Same pin style as the menu stacking census: the stylesheet is the runtime
  // truth for the drawer, so the rules that make an open sidebar a fixed
  // overlay below the breakpoint are asserted verbatim. Without them the
  // drawer degrades to a 0-width grid column (invisible, uncloseable nav).
  const css = readFileSync(join(__dirname, "../styles.css"), "utf8");
  const narrowBlocks = [...css.matchAll(/@media \(max-width: 880px\) \{/g)].map((m) => {
    const open = css.indexOf("{", m.index);
    let depth = 0;
    let end = open;
    for (let i = open; i < css.length; i++) {
      if (css[i] === "{") depth++;
      if (css[i] === "}") { depth--; if (depth === 0) { end = i; break; } }
    }
    return css.slice(open + 1, end);
  });
  const drawerRules = narrowBlocks.find((block) => block.includes(".app-shell.sidebar-open .thread-sidebar"));
  const drawerRule = (selector) => (drawerRules || "").includes(selector);

  it("pins the open sidebar as a fixed overlay above the rail", () => {
    expect(drawerRules).toBeTruthy();
    expect(drawerRule("position: fixed")).toBe(true);
    expect(drawerRule("z-index: 80")).toBe(true);
    expect(drawerRule("width: min(300px, 85vw)")).toBe(true);
  });

  it("fills the drawer's inner wrapper and drops the resize handle", () => {
    expect(drawerRule(".thread-sidebar-inner { width: 100%")).toBe(true);
    expect(drawerRule(".panel-resize-handle--sidebar")).toBe(true);
  });
});