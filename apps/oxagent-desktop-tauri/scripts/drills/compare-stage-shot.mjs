#!/usr/bin/env node
// Capture the benchmark compare stage: open the Bench tab, click a run's
// compare affordance, and shoot the stage once every live panel has settled.
//
// Usage:
//   STAGE_SESSION_ID=<session> STAGE_OUT=/path/shot.png \
//   OXAGENT_GATEWAY_URL=http://127.0.0.1:18905 OXAGENT_GATEWAY_TOKEN=… \
//   node scripts/drills/compare-stage-shot.mjs

import { launchApp } from "./lib.mjs";

const SID = process.env.STAGE_SESSION_ID || "";
const OUT = process.env.STAGE_OUT || "/tmp/compare-stage.png";
const SETTLE_MS = Number(process.env.STAGE_SETTLE_MS || 18000);
const VIEWPORT = { width: 1480, height: 940 };

const log = (...args) => console.log("[compare-stage-shot]", ...args);

const { browser, page } = await launchApp(SID, {});
try {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.setViewportSize(VIEWPORT);
  await page.evaluate(() => localStorage.setItem("oxagent.centerTab", "benchmarks"));
  // The stage builds absolute artifact URLs from state.baseUrl, which the dev
  // lane otherwise leaves at the app's default 18789. Name the lane's gateway.
  const gatewayBase = process.env.OXAGENT_GATEWAY_URL || "";
  await page.evaluate((base) => {
    if (base) localStorage.setItem("oxagent.gatewayUrl", base);
  }, gatewayBase);
  await page.reload({ waitUntil: "domcontentloaded" });
  await page.waitForTimeout(2000);

  // The compare affordance is the RUN card's menu (the definition card has its
  // own) — open it the way the tests do, with a right-click on the run card.
  const runCard = page.locator('[data-run]:not([data-action])').first();
  await runCard.waitFor({ timeout: 30000 });
  await runCard.click({ button: "right" });
  let compare = page.locator('[data-action="open-run-compare"]').first();
  if (!(await compare.count())) {
    // Fall back to the card's ⋯ affordance when the run renders one.
    await page.locator('[data-action="toggle-card-menu"]').nth(1).click();
    compare = page.locator('[data-action="open-run-compare"]').first();
  }
  await compare.waitFor({ timeout: 15000 });
  log("run menu open, choosing Compare artifacts side by side");
  await compare.click();
  await page.waitForSelector("#compareStage", { timeout: 30000 });
  page.on("console", (message) => log(`console:${message.type()}: ${message.text().slice(0, 160)}`));
  await page
    .waitForFunction(
      () => document.querySelectorAll("#compareStage iframe").length >= 2,
      { timeout: 30000 },
    )
    .catch(async () => {
      const state = await page.evaluate(() => {
        const stage = document.querySelector("#compareStage");
        return {
          stage: Boolean(stage),
          panels: stage?.querySelectorAll(".compare-panel").length ?? 0,
          frames: [...(stage?.querySelectorAll("iframe") ?? [])].map((frame) => frame.src),
          body: (stage?.textContent || "").slice(0, 200),
        };
      });
      log(`panels did not both mount: ${JSON.stringify(state)}`);
    });
  // Each panel builds its own three.js scene from a CDN.
  await page.waitForTimeout(SETTLE_MS);
  const frames = await page.evaluate(() => ({
    srcs: [...document.querySelectorAll("#compareStage iframe")].map((f) => f.src),
    selected: window.localStorage.getItem("oxagent.selectedSession"),
  }));
  log(`frames: ${JSON.stringify(frames.srcs)}`);
  log(`selected session (localStorage): ${frames.selected}`);
  await page.screenshot({ path: OUT });
  const panels = await page.locator("#compareStage .compare-panel").count();
  log(`wrote ${OUT} — ${panels} panels at ${VIEWPORT.width}x${VIEWPORT.height}`);
} finally {
  await browser.close();
}
