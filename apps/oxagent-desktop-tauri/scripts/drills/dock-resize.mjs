#!/usr/bin/env node
// Drill: panel resize (src/panel-resize.js) — the sidebar and side-panel
// drag handles as REAL separators against a live gateway. The pure clamp
// math has a unit pin (panel-resize.test.js); nothing live drove the
// pointer drags, the keyboard steps, the double-click reset, the
// localStorage restore, or the legacy-key migration — exactly the
// geometry an operator chooses that a morphdom re-render or a reload
// could silently revert.
//
// Walked (chromium default, `--engine=webkit` parity):
//   1. both handles render as focusable vertical separators carrying the
//      panel's own aria min/max bounds;
//   2. dragging the sidebar handle far past its clamp lands exactly on
//      the max (460), far the other way lands on the min (220);
//   3. keyboard: ArrowRight/ArrowLeft step ±PANEL_RESIZE_STEP (24px),
//      Home resets to the layout default (300);
//   4. double-click resets a dragged width to the default;
//   5. a dragged width persists (localStorage oxagent.sidebarW) and
//      restores across a full page reload;
//   6. the vw caps bind live: at 1120px the sidebar ceiling is
//      min(460, 0.34 × 1120) — dragging past it stops at the vw cap, and
//      a width saved wide re-clamps on restore;
//   7. the side-panel handle drags to its own clamps (320/720) and
//      persists under oxagent.sidePanelW;
//   8. the legacy oxagent.inspectorW key migrates on boot (applied as the
//      side-panel width, rewritten under the new key on the next persist);
//   9. the vw-cap layers stay in sync: at 1000px (the ≤1180 tier, where the
//      CSS grid caps tighten to 30vw/40vw) and 1360px (the base tier's
//      34vw/42vw), dragging each panel to its ceiling must leave the JS var
//      at min(max, fraction × vw) AND the rendered track at min(var, tier
//      × vw) — a one-sided edit on either layer fails the leg.
//
// Usage:
//   npm run drill:dock-resize
//   npm run drill:dock-resize -- --engine=webkit
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXMARK_DRILL_EVIDENCE_DIR (default /tmp/oxagent-dock-resize).

import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { createSession, deleteSession, launchApp, probeGateway } from "./lib.mjs";

const EVIDENCE_DIR = process.env.OXMARK_DRILL_EVIDENCE_DIR || "/tmp/oxagent-dock-resize";

// RESIZABLE_PANELS constants mirrored from src/panel-resize.js — the drill
// asserts against these numbers, so a deliberate clamp change must update
// the drill with it.
const SIDEBAR = { key: "oxagent.sidebarW", def: 300, min: 220, max: 460, vw: 0.34 };
const PANEL = { key: "oxagent.sidePanelW", legacyKey: "oxagent.inspectorW", def: 480, min: 320, max: 720, vw: 0.42 };
const STEP = 24;

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const log = (...a) => console.log("[dock-resize]", ...a);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/// Current applied widths (inline CSS vars + rendered rects) and what
/// persistence holds — one read so every assert compares atomically.
const geometry = (page) =>
  page.evaluate(() => {
    const rect = (sel) => {
      const el = document.querySelector(sel);
      if (!el) return -1;
      const r = el.getBoundingClientRect();
      return Math.round(r.width || -1);
    };
    return {
      sidebarVar: document.documentElement.style.getPropertyValue("--sidebar-w").trim(),
      sidebarRect: rect("#threadSidebar"),
      panelVar: document.documentElement.style.getPropertyValue("--inspector-w").trim(),
      panelRect: rect("#inspectorPane"),
      sidebarW: localStorage.getItem("oxagent.sidebarW"),
      panelW: localStorage.getItem("oxagent.sidePanelW"),
      legacyW: localStorage.getItem("oxagent.inspectorW"),
    };
  });

const ariaOf = (page, action) =>
  page.evaluate((a) => {
    const h = document.querySelector(`[data-action="${a}"]`);
    if (!h) return null;
    return {
      role: h.getAttribute("role"),
      orientation: h.getAttribute("aria-orientation"),
      min: h.getAttribute("aria-valuemin"),
      max: h.getAttribute("aria-valuemax"),
      now: h.getAttribute("aria-valuenow"),
      tabindex: h.getAttribute("tabindex"),
    };
  }, action);

/// Drag a resize handle to a target clientX. locator.hover() does the
/// hit-test retry (boot entry animations move the handle), and the target
/// is clamped inside the viewport — pointer events only exist on-screen.
async function dragToX(page, action, targetX) {
  const handle = page.locator(`[data-action="${action}"]`);
  const vp = page.viewportSize();
  const x = Math.max(4, Math.min(vp.width - 5, Math.round(targetX)));
  await handle.hover();
  await sleep(150);
  const box = await handle.boundingBox();
  if (!box) throw new Error(`no ${action} handle visible`);
  const y = Math.round(box.y + box.height / 2);
  await page.mouse.down();
  await page.mouse.move(x, y, { steps: 12 });
  await page.mouse.up();
  await sleep(300);
}

/// Open the side panel so the panel handle exists. The panel chrome renders
/// the handle regardless of the body (an unseeded workspace shows the
/// placeholder instead of a tree — the handle is the reliable anchor).
async function openSidePanel(page) {
  await page.evaluate(() => document.querySelector('[data-action="toggle-side-panel"]')?.click());
  await page.waitForSelector('[data-action="open-panel-tab"][data-panel-type="explorer"]', { timeout: 10000 });
  await page.evaluate(() => {
    [...document.querySelectorAll('[data-action="open-panel-tab"]')]
      .find((b) => b.dataset.panelType === "explorer")?.click();
  });
  await page.waitForSelector('[data-action="sidepanel-resize"]', { timeout: 15000 });
}

async function main() {
  await probeGateway();
  const sid = await createSession("dock-resize drill");
  log("session", sid);
  const { browser, page } = await launchApp(sid);
  try {
    await page.waitForSelector('[data-action="sidebar-resize"]', { timeout: 15000 });

    // ── 1. Both handles carry the separator contract.
    const sb = await ariaOf(page, "sidebar-resize");
    check("the sidebar handle is a focusable vertical separator with its bounds",
      sb?.role === "separator" && sb?.orientation === "vertical" &&
        sb?.min === String(SIDEBAR.min) && sb?.max === String(SIDEBAR.max) &&
        sb?.tabindex === "0" && Number(sb?.now) >= SIDEBAR.min,
      JSON.stringify(sb));

    // ── 2. Drag clamps: past the max → 460, past the min → 220.
    let geo = await geometry(page);
    const leftEdge = Math.round(geo.sidebarRect); // handle sits on the pane's right edge
    await dragToX(page, "sidebar-resize", 4000);
    geo = await geometry(page);
    check("dragging far right clamps at the sidebar max",
      geo.sidebarVar === `${SIDEBAR.max}px` && Math.abs(geo.sidebarRect - SIDEBAR.max) <= 2,
      JSON.stringify({ var: geo.sidebarVar, rect: geo.sidebarRect }));
    await dragToX(page, "sidebar-resize", -4000);
    geo = await geometry(page);
    check("dragging far left clamps at the sidebar min",
      geo.sidebarVar === `${SIDEBAR.min}px` && Math.abs(geo.sidebarRect - SIDEBAR.min) <= 2,
      JSON.stringify({ var: geo.sidebarVar, rect: geo.sidebarRect }));
    void leftEdge;

    // ── 3. Keyboard: ±24 steps, Home resets to the default.
    await page.focus('[data-action="sidebar-resize"]');
    await page.keyboard.press("ArrowRight");
    await page.keyboard.press("ArrowRight");
    geo = await geometry(page);
    check("arrow keys step the width by the panel step",
      geo.sidebarVar === `${SIDEBAR.min + 2 * STEP}px`, geo.sidebarVar);
    await page.keyboard.press("Home");
    geo = await geometry(page);
    check("Home resets to the layout default and drops the stored width",
      geo.sidebarVar === "" && Math.abs(geo.sidebarRect - SIDEBAR.def) <= 2 &&
        geo.sidebarW === null,
      JSON.stringify({ var: geo.sidebarVar, rect: geo.sidebarRect, stored: geo.sidebarW }));

    // ── 4. Double-click resets a dragged width.
    await dragToX(page, "sidebar-resize", SIDEBAR.def + 60);
    geo = await geometry(page);
    check("a drag to the target lands", geo.sidebarVar === `${SIDEBAR.def + 60}px`, geo.sidebarVar);
    await page.locator('[data-action="sidebar-resize"]').dblclick();
    await sleep(300);
    geo = await geometry(page);
    check("double-click snaps back to the default",
      geo.sidebarVar === "" && Math.abs(geo.sidebarRect - SIDEBAR.def) <= 2,
      JSON.stringify({ var: geo.sidebarVar, rect: geo.sidebarRect }));

    // ── 5. Persistence: a dragged width survives a full reload.
    await dragToX(page, "sidebar-resize", SIDEBAR.max - 40);
    geo = await geometry(page);
    check("the dragged width persists under oxagent.sidebarW",
      geo.sidebarW === `${SIDEBAR.max - 40}px`, geo.sidebarW);
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForSelector('[data-action="sidebar-resize"]', { timeout: 15000 });
    geo = await geometry(page);
    check("a reload restores the persisted width",
      geo.sidebarVar === `${SIDEBAR.max - 40}px` &&
        Math.abs(geo.sidebarRect - (SIDEBAR.max - 40)) <= 2,
      JSON.stringify({ var: geo.sidebarVar, rect: geo.sidebarRect }));

    // ── 6. The vw cap binds at the narrow window and re-clamps restores.
    // restorePanelWidths re-clamps AT BOOT, so the window must already be
    // narrow when the reload lands: persist the wide width, resize first,
    // reload, and the boot-time clamp must yield to min(460, 0.34×1120).
    const vwCeiling = Math.round(SIDEBAR.vw * 1120);
    await page.setViewportSize({ width: 1120, height: 800 });
    await sleep(500);
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForSelector('[data-action="sidebar-resize"]', { timeout: 15000 });
    geo = await geometry(page);
    // The JS clamp yields to the vw cap at boot (var = 381); the rendered
    // pane is additionally capped by the grid's CSS safety net against its
    // container, so the rendered contract is "never exceeds the vw cap",
    // not "equals it".
    check("re-clamped on restore: the stored width yields to the vw cap",
      geo.sidebarVar === `${vwCeiling}px` && geo.sidebarRect <= vwCeiling + 2 &&
        geo.sidebarRect >= SIDEBAR.min,
      JSON.stringify({ var: geo.sidebarVar, rect: geo.sidebarRect, vwCeiling }));
    await dragToX(page, "sidebar-resize", 4000); // drag right at 1120px
    geo = await geometry(page);
    check("dragging past the cap at the narrow window stops at the vw cap",
      geo.sidebarVar === `${vwCeiling}px`, geo.sidebarVar);
    mkdirSync(EVIDENCE_DIR, { recursive: true });
    await page.screenshot({ path: join(EVIDENCE_DIR, "sidebar-vw-cap-1120.png") });

    // ── 7. The side-panel handle clamps and persists under its own key.
    // The 720 max needs viewport ≥ 720/0.42 ≈ 1715 — at a narrower window
    // the vw cap (0.42 × vw) binds first, which leg 6 already pinned.
    await page.setViewportSize({ width: 1800, height: 1000 });
    await sleep(400);
    await openSidePanel(page);
    const sp = await ariaOf(page, "sidepanel-resize");
    check("the side-panel handle carries the separator contract with its bounds",
      sp?.role === "separator" && sp?.min === String(PANEL.min) && sp?.max === String(PANEL.max),
      JSON.stringify(sp));
    await dragToX(page, "sidepanel-resize", -4000); // edge is left: drag left grows
    geo = await geometry(page);
    check("dragging far left clamps at the side-panel max",
      geo.panelVar === `${PANEL.max}px` && Math.abs(geo.panelRect - PANEL.max) <= 2,
      JSON.stringify({ var: geo.panelVar, rect: geo.panelRect }));
    check("the side-panel width persists under oxagent.sidePanelW",
      geo.panelW === `${PANEL.max}px`, geo.panelW);
    await dragToX(page, "sidepanel-resize", 4000);
    geo = await geometry(page);
    check("dragging far right clamps at the side-panel min",
      geo.panelVar === `${PANEL.min}px` && Math.abs(geo.panelRect - PANEL.min) <= 2,
      JSON.stringify({ var: geo.panelVar, rect: geo.panelRect }));
    await page.screenshot({ path: join(EVIDENCE_DIR, "sidepanel-clamps.png") });

    // ── 8. The legacy inspector key migrates on boot.
    // Drop the new key, seed only the legacy one, reload: restorePanelWidths
    // must read it, apply it, and leave the new key to the next persist.
    const legacy = PANEL.def - 60;
    await page.evaluate(([oldKey, newKey, value]) => {
      localStorage.removeItem(newKey);
      localStorage.setItem(oldKey, `${value}px`);
    }, [PANEL.legacyKey, PANEL.key, legacy]);
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForSelector('[data-action="sidebar-resize"]', { timeout: 15000 });
    geo = await geometry(page);
    check("the legacy oxagent.inspectorW key migrates to the panel width on boot",
      geo.panelVar === `${legacy}px`, geo.panelVar);
    // A keyboard step now persists under the NEW key (the migration rewrite).
    await openSidePanel(page);
    await page.focus('[data-action="sidepanel-resize"]');
    await page.keyboard.press("ArrowLeft");
    geo = await geometry(page);
    check("the next persist writes the new key (migration completed)",
      geo.panelW === `${legacy + STEP}px`, geo.panelW);

    // ── 9. vw-cap sync (F-UI-9 pin): the JS clamp fractions and the CSS grid
    // caps must name the same numbers — 34vw/42vw above 1180px, the media
    // query's tighter 30vw/40vw at ≤1180px. At each tier, drag each panel to
    // its ceiling: the applied var must equal the JS clamp
    // min(max, round(fraction × vw)) AND the rendered track must equal
    // min(var, tier × vw) — 1000px therefore shows rect < var BY DESIGN
    // (the CSS tier binds), 1360px shows them equal. A one-sided edit on any
    // observable side fails the leg (a looser BASE cap is unobservable — the
    // JS clamp still binds first). 1360px also pins the sidebar at its static
    // 460 max (0.34 × 1360 = 462 rounds past it) while the panel stays
    // vw-bound at 571.
    for (const width of [1000, 1360]) {
      const tier = width <= 1180 ? { sb: 0.3, sp: 0.4 } : { sb: SIDEBAR.vw, sp: PANEL.vw };
      await page.setViewportSize({ width, height: 800 });
      await sleep(400);
      const sbVar = Math.min(SIDEBAR.max, Math.round(SIDEBAR.vw * width));
      const sbRect = Math.round(Math.min(sbVar, tier.sb * width));
      await dragToX(page, "sidebar-resize", 4000);
      geo = await geometry(page);
      check(`sidebar vw-cap sync at ${width}px (var ${sbVar}px, track ${sbRect}px)`,
        geo.sidebarVar === `${sbVar}px` && Math.abs(geo.sidebarRect - sbRect) <= 2,
        JSON.stringify({ var: geo.sidebarVar, rect: geo.sidebarRect, expected: { var: sbVar, rect: sbRect } }));
      const spVar = Math.min(PANEL.max, Math.round(PANEL.vw * width));
      const spRect = Math.round(Math.min(spVar, tier.sp * width));
      await dragToX(page, "sidepanel-resize", -4000);
      geo = await geometry(page);
      check(`side-panel vw-cap sync at ${width}px (var ${spVar}px, track ${spRect}px)`,
        geo.panelVar === `${spVar}px` && Math.abs(geo.panelRect - spRect) <= 2,
        JSON.stringify({ var: geo.panelVar, rect: geo.panelRect, expected: { var: spVar, rect: spRect } }));
    }
    await page.screenshot({ path: join(EVIDENCE_DIR, "vw-caps-sync-1360.png") });
  } finally {
    await browser.close();
    await deleteSession(sid).catch(() => {});
  }

  const failed = results.filter((r) => !r.ok);
  log(`${results.length - failed.length}/${results.length} checks passed`);
  if (failed.length) process.exit(1);
}

main().catch((error) => {
  console.error("[dock-resize] FAILED:", error.message);
  process.exit(1);
});
