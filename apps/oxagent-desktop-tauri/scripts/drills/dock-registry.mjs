#!/usr/bin/env node
// Drill: the dock tab registry's chrome — the parts of the right dock no
// other drill touches. explorer-journey owns the Explorer reading journey;
// this one owns the CONTAINER: the SIDE_PANEL_TYPES launcher, multi-tab
// strips, the close cascade, whole-panel float, and every return path.
//
// Walked against a real gateway (no provider needed — no run is started):
//   1. the launcher grid lists every registered type;
//   2. three tabs stack in the strip; closing the active tab activates the
//      next one at the same position;
//   3. a middle-click closes a tab (the strip's auxclick convention);
//   4. closing the last tab closes the whole panel;
//   5. closing the panel clears the viewer selection (reopen → default
//      empty state, no selected row);
//   6. Float detaches the whole panel: the dock collapses to a stub, the
//      float window carries the tab strip, and a tab switch inside the
//      float re-renders the float's body;
//   7. the float's every close path returns the panel to the dock with its
//      tabs intact (the float's ×, the dock stub's Return, the header
//      toggle);
//   8. a reload closes the panel entirely — dock state is in-memory, and
//      the drill pins that expected state instead of assuming it;
//   9. the float window's resize contract on the Command Center (the only
//      surface with edge grips): corner drag grows both axes, an edge grip
//      drives one axis alone, the resize floors at the configured minimum,
//      and the settled geometry persists across a close + re-open.
//
// Usage:
//   npm run drill:dock-registry
//   npm run drill:dock-registry -- --engine=webkit
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXMARK_DRILL_EVIDENCE_DIR (default /tmp/oxagent-dock-registry).

import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { createSession, deleteSession, gateway, launchApp, openSidePanelTab, probeGateway } from "./lib.mjs";

const EVIDENCE_DIR = process.env.OXMARK_DRILL_EVIDENCE_DIR || "/tmp/oxagent-dock-registry";

/// One seed file: leg 5 needs a real tree entry to select, and an empty
/// workspace renders the "No files in this project." placeholder instead of
/// a tree.
function seedWorkspace(root) {
  mkdirSync(root, { recursive: true });
  writeFileSync(join(root, "notes.md"), "- dock-registry seed\n");
}

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const log = (...a) => console.log("[dock-registry]", ...a);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/// Drag one of the Command Center float's resize grips by (dx, dy). The
/// Corner grip is hover-revealed, so hover-grab first;
/// the move target is clamped on-screen because pointer events only exist
/// there — a leg that wants the minimum-size floor asserts the FLOOR, not
/// the dragged delta.
async function dragGrip(page, dir, dx, dy) {
  const grip = page.locator(`#floatWindow-command [data-float-resize-dir="${dir}"]`);
  await grip.hover();
  await sleep(150);
  const box = await grip.boundingBox();
  if (!box) throw new Error(`no ${dir} resize grip visible`);
  const vp = page.viewportSize();
  const x = Math.max(4, Math.min(vp.width - 5, Math.round(box.x + box.width / 2 + dx)));
  const y = Math.max(4, Math.min(vp.height - 5, Math.round(box.y + box.height / 2 + dy)));
  await page.mouse.down();
  await page.mouse.move(x, y, { steps: 10 });
  await page.mouse.up();
  await sleep(300);
}

const commandFloatRect = (page) => page.evaluate(() => {
  const win = document.querySelector("#floatWindow-command");
  if (!win) return null;
  const r = win.getBoundingClientRect();
  return { x: Math.round(r.left), y: Math.round(r.top), w: Math.round(r.width), h: Math.round(r.height) };
});
const near = (a, b) => Math.abs(a - b) <= 2;

/// Drag the float's title bar (not its buttons) by (dx, dy) — the drag
/// gesture's settle fold (transform → left/top + state commit).
async function dragBar(page, dx, dy) {
  const bar = page.locator("#floatWindow-command .float-window-title");
  await bar.hover();
  await sleep(150);
  const box = await bar.boundingBox();
  if (!box) throw new Error("no float title bar visible");
  await page.mouse.down();
  await page.mouse.move(Math.round(box.x + box.width / 2 + dx), Math.round(box.y + box.height / 2 + dy), { steps: 10 });
  await page.mouse.up();
  await sleep(300);
}

const panelSnapshot = (page) => page.evaluate(() => {
  const dock = document.querySelector("#inspectorPane");
  return {
    panelOpen: Boolean(document.querySelector('[data-action="close-side-panel"]')),
    dockText: dock?.innerText || "",
    tabs: [...document.querySelectorAll(".panel-tab")].map((t) => ({
      id: t.querySelector(".panel-tab-btn")?.dataset.tabId || "",
      active: t.classList.contains("active"),
    })),
    float: Boolean(document.querySelector('#floatWindow-canvas[data-float-window="canvas"]')),
    stub: (dock?.innerText || "").includes("The panel is floating."),
    selectedRow: dock?.querySelector(".explorer-entry--selected")?.dataset.path || "",
    launcher: Boolean(dock?.querySelector(".panel-launcher")),
  };
});

async function main() {
  await probeGateway();
  const sid = await createSession("dock-registry drill");
  log("session", sid);
  const session = await (await gateway(`/api/v1/sessions/${sid}`)).json();
  seedWorkspace(session.project_root);
  log("seeded", session.project_root);
  const { browser, page } = await launchApp(sid);
  try {
    // ── 1. The launcher grid lists every registered type.
    await page.evaluate(() => document.querySelector('[data-action="toggle-side-panel"]')?.click());
    await page.waitForSelector(".panel-launcher", { timeout: 10000 });
    const launched = await page.evaluate(() =>
      [...document.querySelectorAll('[data-action="open-panel-tab"]')].map((b) => b.dataset.panelType));
    for (const type of ["canvas", "review", "canvas", "explorer"]) {
      check(`the launcher lists "${type}"`, launched.includes(type), JSON.stringify(launched));
    }

    // ── 2. Three tabs stack; closing the active tab activates the next.
    await openSidePanelTab(page, "explorer");
    await openSidePanelTab(page, "canvas");
    await openSidePanelTab(page, "review");
    let snap = await panelSnapshot(page);
    check("three tabs stack in the strip", snap.tabs.length === 3, JSON.stringify(snap.tabs));
    check("the last-opened tab is active", snap.tabs.find((t) => t.active)?.id === "review", JSON.stringify(snap.tabs));

    await page.evaluate(() => {
      [...document.querySelectorAll('[data-action="close-panel-tab"]')]
        .find((b) => b.dataset.tabId === "review")?.click();
    });
    await sleep(400);
    snap = await panelSnapshot(page);
    // Closing the LAST-positioned tab: the next tab at that position
    // (canvas) becomes active — the removed tab itself can never be.
    check("closing the active tab activates the tab at its position",
      snap.tabs.length === 2 && snap.tabs.find((t) => t.active)?.id === "canvas",
      JSON.stringify(snap.tabs));

    // ── 3. A middle-click closes a tab too (the strip's auxclick listener).
    await page.locator('.panel-tab .panel-tab-btn[data-tab-id="canvas"]').click({ button: "middle" });
    await sleep(400);
    snap = await panelSnapshot(page);
    check("a middle-click closes a tab",
      snap.tabs.length === 1 && snap.tabs[0].id === "explorer", JSON.stringify(snap.tabs));

    // ── 4. Closing the last tab closes the whole panel.
    await page.evaluate(() => {
      [...document.querySelectorAll('[data-action="close-panel-tab"]')]
        .find((b) => b.dataset.tabId === "explorer")?.click();
    });
    await sleep(400);
    snap = await panelSnapshot(page);
    check("closing the last tab closes the panel", !snap.panelOpen && snap.tabs.length === 0,
      JSON.stringify(snap));

    // ── 5. Closing the panel clears the viewer selection.
    await openSidePanelTab(page, "explorer");
    await page.waitForSelector("#inspectorPane .explorer-tree", { timeout: 15000 });
    await page.evaluate(() => {
      document.querySelector('[data-action="select-explorer-file"][data-path="notes.md"]')?.click();
    });
    await page.waitForFunction(() =>
      document.querySelector("#inspectorPane .explorer-entry--selected"), { timeout: 10000 });
    await page.evaluate(() => document.querySelector('[data-action="close-side-panel"]')?.click());
    await sleep(400);
    await openSidePanelTab(page, "explorer");
    await page.waitForSelector("#inspectorPane .explorer-tree", { timeout: 15000 });
    snap = await panelSnapshot(page);
    check("a panel close clears the viewer selection (reopen is a clean slate)",
      !snap.selectedRow && (await panelSnapshot(page)).dockText.includes("Select a file"),
      `selected=${snap.selectedRow}`);

    // ── 6. Float detaches the whole panel; the float carries the tab strip.
    await page.evaluate(() => document.querySelector('[data-action="float-panel"]')?.click());
    await page.waitForSelector('#floatWindow-canvas[data-float-window="canvas"]', { timeout: 10000 });
    snap = await panelSnapshot(page);
    check("floating collapses the dock to its stub", snap.float && snap.stub, JSON.stringify(snap));
    const floatTabs = await page.evaluate(() =>
      [...document.querySelectorAll("#floatWindow-canvas .panel-tab")].map((t) =>
        t.querySelector(".panel-tab-btn")?.dataset.tabId));
    check("the float window carries the tab strip", floatTabs.includes("explorer"), JSON.stringify(floatTabs));
    await page.evaluate(() => {
      const floatMenu = document.querySelector("#floatWindow-canvas [data-action=\"toggle-panel-launcher\"]");
      floatMenu?.click();
    });
    await page.waitForSelector('#floatWindow-canvas [data-action="open-panel-tab"][data-panel-type="review"]', { timeout: 10000 });
    await page.evaluate(() => {
      [...document.querySelectorAll('#floatWindow-canvas [data-action="open-panel-tab"]')]
        .find((b) => b.dataset.panelType === "review")?.click();
    });
    await page.waitForFunction(() =>
      [...document.querySelectorAll("#floatWindow-canvas .panel-tab.active .panel-tab-btn")]
        .some((b) => b.dataset.tabId === "review"), { timeout: 10000 });
    check("a tab switch inside the float re-renders the float's body",
      (await page.evaluate(() =>
        document.querySelector("#floatWindow-canvas .inspector-body")?.innerText || ""))
        .includes("Working tree"));
    mkdirSync(EVIDENCE_DIR, { recursive: true });
    await page.screenshot({ path: join(EVIDENCE_DIR, "dock-float-stub.png") });

    // ── 7. Every float close path returns the panel to the dock, tabs intact.
    await page.evaluate(() => {
      [...document.querySelectorAll('[data-action="return-panel-to-dock"]')]
        .find((b) => b.offsetParent !== null)?.click();
    });
    await sleep(400);
    snap = await panelSnapshot(page);
    check("the dock stub's Return restores the docked panel",
      !snap.float && !snap.stub && snap.panelOpen && snap.tabs.length === 2, JSON.stringify(snap));

    await page.evaluate(() => document.querySelector('[data-action="float-panel"]')?.click());
    await page.waitForSelector('#floatWindow-canvas[data-float-window="canvas"]', { timeout: 10000 });
    await page.evaluate(() =>
      document.querySelector('#floatWindow-canvas [data-action="float-window-close"][data-window="canvas"]')?.click());
    await sleep(400);
    snap = await panelSnapshot(page);
    check("the float's × returns the panel to the dock (tabs are state, nothing destroyed)",
      !snap.float && snap.panelOpen && snap.tabs.length === 2, JSON.stringify(snap));

    await page.evaluate(() => document.querySelector('[data-action="float-panel"]')?.click());
    await page.waitForSelector('#floatWindow-canvas[data-float-window="canvas"]', { timeout: 10000 });
    await page.evaluate(() => document.querySelector('[data-action="toggle-side-panel"]')?.click());
    await sleep(400);
    snap = await panelSnapshot(page);
    check("the header toggle recalls a floated panel to the dock",
      !snap.float && snap.panelOpen, JSON.stringify(snap));

    // ── 8. A reload closes the panel entirely (dock state is in-memory).
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForSelector('[data-action="select-session"]', { timeout: 15000 });
    snap = await panelSnapshot(page);
    check("a reload closes the panel and leaves no float behind",
      !snap.panelOpen && !snap.float && !snap.stub, JSON.stringify(snap));
    await page.screenshot({ path: join(EVIDENCE_DIR, "dock-after-reload.png") });

    // ── 9. Float-window resize — the generic chrome's resize contract
    //      (float-gesture.js + state/float.js), driven on the Command Center:
    //      the only surface that opts into edge grips. The corner drag grows
    //      both axes; an edge grip drives one axis alone; a resize floors at
    //      the window's configured minimum (the drag is clamped on-screen, so
    //      the floor — not the delta — is the assert); settled geometry
    //      persists and survives a close + re-open.
    await page.evaluate(() =>
      document.querySelector('[data-action="command-window"]')?.click());
    await page.waitForSelector('#floatWindow-command[data-float-window="command"]', { timeout: 10000 });
    const grips = await page.evaluate(() => {
      const all = [...document.querySelectorAll('#floatWindow-command [data-float-resize]')];
      return {
        dirs: all.map((g) => g.dataset.floatResizeDir).join(","),
        cornerLabel: all.find((g) => g.dataset.floatResizeDir === "se")?.getAttribute("aria-label") || "",
        widthLabel: all.find((g) => g.dataset.floatResizeDir === "e")?.getAttribute("aria-label") || "",
      };
    });
    check("the Command Center float carries the corner + both edge grips (aria-labeled)",
      grips.dirs === "se,e,s" && grips.cornerLabel.includes("Resize") && grips.widthLabel.includes("width"),
      JSON.stringify(grips));

    // A window anchored right:24px has no on-screen headroom to its right or
    // above it (the drag clamps at the viewport gutter) — resize follows the
    // pointer, and pointer events only exist on-screen — so the resize legs
    // first reposition the window left+down with the title-bar drag. Position
    // asserts stay RELATIVE: the chrome's restore clamp (onScreenCoordinate)
    // legally re-derives top whenever the committed box would overflow the
    // viewport, so absolute y is not stable across gestures — sizes are.
    const placed = await commandFloatRect(page);
    await dragBar(page, -400, 40);
    const moved = await commandFloatRect(page);
    check("a title-bar drag repositions the window (settle folds transform into left/top)",
      placed && moved && near(moved.x, placed.x - 400) && moved.y > placed.y
        && near(moved.w, placed.w) && near(moved.h, placed.h),
      `placed=${JSON.stringify(placed)} moved=${JSON.stringify(moved)}`);

    const start = moved;
    await dragGrip(page, "se", 120, 80);
    const grown = await commandFloatRect(page);
    check("a corner drag grows both axes by the dragged delta (flush-on-release)",
      start && grown && near(grown.w, start.w + 120) && near(grown.h, start.h + 80),
      `start=${JSON.stringify(start)} grown=${JSON.stringify(grown)}`);

    await dragGrip(page, "e", 100, -60);
    const widthOnly = await commandFloatRect(page);
    check("an edge grip drives one axis: width +100 with the height held",
      widthOnly && near(widthOnly.w, grown.w + 100) && near(widthOnly.h, grown.h),
      `after=${JSON.stringify(widthOnly)} (height expected ${grown?.h})`);

    await dragGrip(page, "s", -40, 50);
    const heightOnly = await commandFloatRect(page);
    check("the bottom edge drives height alone",
      heightOnly && near(heightOnly.w, widthOnly.w) && near(heightOnly.h, widthOnly.h + 50),
      `after=${JSON.stringify(heightOnly)}`);

    await dragGrip(page, "se", -4000, -4000);
    const floored = await commandFloatRect(page);
    check("a resize floors at the window's configured minimum (360x280)",
      floored && floored.w === 360 && floored.h === 280,
      `floored=${JSON.stringify(floored)}`);

    const stored = await page.evaluate(() =>
      JSON.parse(localStorage.getItem("oxagent.floatWindow.command") || "{}"));
    check("the settled geometry persists under the window's key",
      stored.w === 360 && stored.h === 280, JSON.stringify(stored));

    await page.evaluate(() =>
      document.querySelector('#floatWindow-command [data-action="float-window-close"][data-window="command"]')?.click());
    await sleep(400);
    await page.evaluate(() =>
      document.querySelector('[data-action="command-window"]')?.click());
    await page.waitForSelector('#floatWindow-command[data-float-window="command"]', { timeout: 10000 });
    const restored = await commandFloatRect(page);
    check("a re-open restores the persisted size (geometry outlives the window)",
      restored && restored.w === 360 && restored.h === 280,
      `restored=${JSON.stringify(restored)}`);
    await page.screenshot({ path: join(EVIDENCE_DIR, "float-resize.png") });
    // Leave a clean slate: closing stops the window's Command Center poll.
    await page.evaluate(() =>
      document.querySelector('#floatWindow-command [data-action="float-window-close"][data-window="command"]')?.click());
  } finally {
    await browser.close();
    await deleteSession(sid).catch(() => {});
  }

  const failed = results.filter((r) => !r.ok);
  log(`${results.length - failed.length}/${results.length} checks passed`);
  if (failed.length) process.exit(1);
}

main().catch((error) => {
  console.error("[dock-registry] FAILED:", error.message);
  process.exit(1);
});
