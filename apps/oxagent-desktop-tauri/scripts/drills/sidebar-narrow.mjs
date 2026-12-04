#!/usr/bin/env node
// Drill: sidebar narrow-width fallbacks (U-9) — the chrome geometry at the
// resize clamps and in the drawer band, pinned from a live probe of the
// Real app (evidence: .oxagent/ui-evidence/-sidebar-narrow/).
//
// The probe measured the design's truth: at sidebar 220/259 the footer
// pills are icon-only (labels hidden under the 250px container query —
// Contract), at 300 they carry labels; search, thread rows, and
// footer all fit inside the pane at every clamp; at an 800px window the
// sidebar collapses to the 48px rail (drawer), `#threadSidebar` hidden.
// This drill pins exactly that.
//
// Walked (chromium default, `--engine=webkit` parity):
//   1. at the 220 minimum: pane == 220, search + thread row + footer all
//      fit inside it, all three footer pills render icon-only;
//   2. at 259 (the icon band's top): still icon-only;
//   3. at 300 (default): the pill labels are back (container ≥ 250px);
//   4. at an 800px window: the sidebar collapses to the activity rail
//      (drawer band — sidebar hidden, rail visible).
//
// Usage:
//   npm run drill:sidebar-narrow
//   npm run drill:sidebar-narrow -- --engine=webkit
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXMARK_DRILL_EVIDENCE_DIR (default /tmp/oxagent-sidebar-narrow).

import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { createSession, deleteSession, launchApp, probeGateway } from "./lib.mjs";

const EVIDENCE_DIR = process.env.OXMARK_DRILL_EVIDENCE_DIR || "/tmp/oxagent-sidebar-narrow";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const log = (...a) => console.log("[sidebar-narrow]", ...a);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/// Sidebar chrome geometry at the current width: the pane and the content
/// that must fit inside it, plus the footer pills' label state.
const chrome = (page) =>
  page.evaluate(() => {
    const pane = document.querySelector("#threadSidebar");
    if (!pane) return null;
    const pr = pane.getBoundingClientRect();
    const cs = getComputedStyle(pane);
    const inside = (sel) => {
      const el = pane.querySelector(sel);
      if (!el) return null;
      const r = el.getBoundingClientRect();
      const ecs = getComputedStyle(el);
      return {
        visible: ecs.display !== "none" && ecs.visibility !== "hidden" && r.width > 0,
        right: Math.round(r.right),
        fits: Math.round(r.right) <= Math.round(pr.right) + 1,
      };
    };
    return {
      pane: {
        w: Math.round(pr.width),
        right: Math.round(pr.right),
        hidden: cs.display === "none" || pr.width === 0,
      },
      search: inside('input[placeholder*="Search"]'),
      threadRow: inside('.thread-item, [data-action="select-session"]'),
      footer: inside(".sidebar-footer"),
      pills: [...pane.querySelectorAll(".sidebar-footer [data-action]")]
        .filter((b) => b.classList.contains("icon") || b.closest(".tool-label") === null)
        .slice(0, 3)
        .map((b) => ({
          text: (b.textContent || "").trim().slice(0, 12),
          w: Math.round(b.getBoundingClientRect().width),
        })),
      labelsVisible: [...pane.querySelectorAll(".sidebar-footer .tool-label")]
        .map((el) => getComputedStyle(el).display !== "none" && el.getBoundingClientRect().width > 0),
      railVisible: (() => {
        const rail = document.querySelector(".activity-rail");
        if (!rail) return null;
        const rr = rail.getBoundingClientRect();
        return getComputedStyle(rail).display !== "none" && rr.width > 0;
      })(),
      viewport: window.innerWidth,
    };
  });

/// Boot at a persisted sidebar width: set the key, reload, wait for chrome.
async function bootAtWidth(page, width) {
  await page.evaluate((w) => {
    if (w === null) localStorage.removeItem("oxagent.sidebarW");
    else localStorage.setItem("oxagent.sidebarW", `${w}px`);
  }, width);
  await page.reload({ waitUntil: "domcontentloaded" });
  await page.waitForSelector("#threadSidebar", { timeout: 15000 });
  await sleep(500);
}

async function main() {
  await probeGateway();
  const sid = await createSession("sidebar-narrow drill");
  log("session", sid);
  const { browser, page } = await launchApp(sid);
  try {
    mkdirSync(EVIDENCE_DIR, { recursive: true });

    // ── 1. The 220 minimum: everything fits, pills icon-only.
    await bootAtWidth(page, 220);
    let c = await chrome(page);
    check("at the 220 minimum the pane renders exactly 220",
      c.pane.w === 220, JSON.stringify(c.pane));
    check("search fits inside the pane at the minimum",
      c.search?.visible && c.search.fits, JSON.stringify(c.search));
    check("a thread row fits inside the pane at the minimum",
      c.threadRow?.visible && c.threadRow.fits, JSON.stringify(c.threadRow));
    check("the footer row fits inside the pane at the minimum",
      c.footer?.visible && c.footer.fits, JSON.stringify(c.footer));
    check("footer pills render icon-only at the minimum (labels hidden)",
      c.labelsVisible.length === 3 && c.labelsVisible.every((v) => v === false) &&
        c.pills.length >= 3 && c.pills.every((p) => p.w > 0),
      JSON.stringify({ labels: c.labelsVisible, pills: c.pills }));
    await page.screenshot({ path: join(EVIDENCE_DIR, "sidebar-220.png") });

    // ── 2. 259: the icon band's top edge — still icon-only.
    await bootAtWidth(page, 259);
    c = await chrome(page);
    check("at 259 the pills stay icon-only (the band holds)",
      c.labelsVisible.every((v) => v === false),
      JSON.stringify(c.labelsVisible));
    await page.screenshot({ path: join(EVIDENCE_DIR, "sidebar-259.png") });

    // ── 3. 300: the default — labels return above the container query.
    await bootAtWidth(page, 300);
    c = await chrome(page);
    check("at 300 (default) the pill labels are visible again",
      c.labelsVisible.every((v) => v === true), JSON.stringify(c.labelsVisible));
    check("the labeled pills still fit inside the footer row",
      c.footer.fits, JSON.stringify(c.footer));
    await page.screenshot({ path: join(EVIDENCE_DIR, "sidebar-300.png") });

    // ── 4. Drawer band: an 800px window collapses the sidebar to the rail.
    // The sidebar is hidden BY DESIGN here, so the wait is for attachment,
    // not visibility (bootAtWidth's visible wait would race the drawer).
    await page.evaluate(() => localStorage.removeItem("oxagent.sidebarW"));
    await page.setViewportSize({ width: 800, height: 900 });
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForSelector("#threadSidebar", { state: "attached", timeout: 15000 });
    await sleep(500);
    c = await chrome(page);
    // The drawer band collapses the pane into a zero-width grid column —
    // measured as a ≤2px sliver, not display:none.
    check("at an 800px window the sidebar collapses (drawer band)",
      c.pane.w <= 2, JSON.stringify(c.pane));
    check("the activity rail stands in for the collapsed sidebar",
      c.railVisible === true, JSON.stringify({ rail: c.railVisible }));
    await page.screenshot({ path: join(EVIDENCE_DIR, "drawer-800.png") });
  } finally {
    await browser.close();
    await deleteSession(sid).catch(() => {});
  }

  const failed = results.filter((r) => !r.ok);
  log(`${results.length - failed.length}/${results.length} checks passed`);
  if (failed.length) process.exit(1);
}

main().catch((error) => {
  console.error("[sidebar-narrow] FAILED:", error.message);
  process.exit(1);
});
