#!/usr/bin/env node
// Capture the page a benchmark cell produced, live in the Canvas panel.
//
// Nothing here is drawn by hand: the drill pushes the cell's captured artifact
// into the session's Canvas (`show_file`, the same operator push the app makes)
// and shoots the settled frame at the capture size.
//
// Usage:
//   HERO_SESSION_ID=<session> HERO_FILE=pagoda.html HERO_OUT=/path/shot.png \
//   OXAGENT_GATEWAY_URL=http://127.0.0.1:18900 OXAGENT_GATEWAY_TOKEN=… \
//   node scripts/drills/hero-canvas.mjs
//
// The push is deliberately ordered AFTER the dock is open: a tab pushed before
// the first paint is missing its per-tab artifact ticket, and the frame loads
// the artifact route without one. The dock width rides the same localStorage
// keys the resize handles write, so the frame is deterministic, not dragged.

import { launchApp, GATEWAY, TOKEN } from "./lib.mjs";

const SID = process.env.HERO_SESSION_ID || "";
if (!SID) throw new Error("HERO_SESSION_ID is required (a session in the target gateway)");
const FILE = process.env.HERO_FILE || "pagoda.html";
const TITLE = process.env.HERO_TITLE || "Jade pagoda";
const OUT = process.env.HERO_OUT || "/tmp/hero-canvas.png";
const SETTLE_MS = Number(process.env.HERO_SETTLE_MS || 15000);
const VIEWPORT = { width: 1480, height: 940 };
// The side panel's own clamp is 42vw; the sidebar's floor is 220px.
const PANEL_W = 620;
const SIDEBAR_W = 220;

const log = (...args) => console.log("[hero-canvas]", ...args);
const headers = { "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}` };

async function clearCanvasTabs() {
  const response = await fetch(`${GATEWAY}/api/v1/sessions/${SID}/canvas`, { headers });
  if (!response.ok) throw new Error(`canvas snapshot failed: HTTP ${response.status}`);
  const snapshot = await response.json();
  for (const tab of snapshot.tabs || []) {
    await fetch(`${GATEWAY}/api/v1/sessions/${SID}/canvas/${tab.id}`, {
      method: "DELETE",
      headers,
    });
  }
  return (snapshot.tabs || []).length;
}

async function pushCanvasFile() {
  const url = process.env.HERO_URL || "";
  const payload = url
    ? { action: "show_url", url, title: TITLE }
    : { action: "show_file", path: FILE, title: TITLE };
  const response = await fetch(`${GATEWAY}/api/v1/sessions/${SID}/canvas`, {
    method: "POST",
    headers,
    body: JSON.stringify(payload),
  });
  const body = await response.text();
  if (!response.ok) throw new Error(`canvas push failed: HTTP ${response.status} ${body}`);
  return JSON.parse(body).tab;
}

const { browser, page } = await launchApp(SID, {});
try {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.setViewportSize(VIEWPORT);
  await page.evaluate(
    ({ panel, sidebar }) => {
      localStorage.setItem("oxagent.sidePanelW", String(panel));
      localStorage.setItem("oxagent.sidebarW", String(sidebar));
    },
    { panel: PANEL_W, sidebar: SIDEBAR_W },
  );
  await page.reload({ waitUntil: "domcontentloaded" });
  await page.waitForTimeout(1200);

  const cleared = await clearCanvasTabs();
  log(`cleared ${cleared} tab(s)`);

  // The Bench tab beside the artifact: the suite the page came from, rather
  // than an empty chat column.
  await page.evaluate(() => {
    const bench = document.querySelector('[data-tab="benchmarks"]')
      || [...document.querySelectorAll(".activity-rail-item, .sidebar-nav-item")]
        .find((element) => /bench/i.test(element.textContent || ""));
    bench?.click();
  });
  await page.waitForTimeout(1500);

  // Open the dock on Canvas, the same two clicks an operator makes.
  await page.evaluate(() => {
    if (!document.querySelector('[data-action="close-side-panel"]')) {
      document.querySelector('[data-action="toggle-side-panel"]')?.click();
    }
    const card = [...document.querySelectorAll('[data-action="open-panel-tab"]')]
      .find((button) => button.dataset.panelType === "canvas");
    card?.click();
  });
  await page.waitForSelector('[data-action="close-side-panel"]', { timeout: 15000 });

  const tab = await pushCanvasFile();
  log(`pushed tab ${tab.id} (${tab.kind}) for ${FILE}`);

  const reload = page.locator('[data-action="reload-canvas"]');
  if (await reload.count()) {
    await reload.first().click();
    log("reloaded the tab list");
  }
  await page.waitForSelector("iframe", { timeout: 25000 });
  // The deliverable builds a three.js scene from a CDN and runs its own intro.
  await page.waitForTimeout(SETTLE_MS);
  await page.screenshot({ path: OUT });
  log(`wrote ${OUT} at ${VIEWPORT.width}x${VIEWPORT.height}`);
} finally {
  await browser.close();
}
