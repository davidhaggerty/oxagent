#!/usr/bin/env node
// Drill: Analytics tab responsive capture (DECK-24). The analytics CSS carries
// a 960px breakpoint, but no drill covered the tab at phone/narrow widths, so
// a clipped KPI card or an overflowing explorer could regress invisibly. This
// drives the real rendered app, opens the Analytics tab, and captures it at the
// ux-loop's four width stops: 390 / 640 / 880 / 1120 px. It also asserts the
// tab stays selected, the analytics surface stays mounted, and that surface's
// box fits inside the viewport at every stop — the screenshots are the
// evidence, the geometry is the gate. DECK-29 adds sibling geometry: KPI tiles
// (`.analytics-kpis > div`), card heads (`.card-head`) and the freshness chip
// (`.analytics-freshness`) are measured for pairwise overlap, panel bounds and
// clipped text without an ellipsis at each stop.
//
// Uses the shared live-validation harness (lib.mjs): it needs a gateway with
// the fake provider wired in, exactly like analytics-explorer-pagination and
// product-screenshots. Set up the isolated lane per scripts/drills/README.md:
//   scripts/make-isolated-config.sh --dir /tmp/oxagent-shots --token "$TOKEN"
//   oxagent gateway start -c /tmp/oxagent-shots/config.toml &
//   OXAGENT_GATEWAY_URL=http://127.0.0.1:18900 OXAGENT_CONFIG_DIR=/tmp/oxagent-shots \
//     npm run web:dev &
//   OXAGENT_GATEWAY_URL=http://127.0.0.1:18900 OXAGENT_GATEWAY_TOKEN="$TOKEN" \
//     npm run drill:analytics-responsive-capture
// and start `npm run drill:fake-provider` alongside it. Never point this at
// the operator's 18789 gateway.
//
// Usage:
//   npm run drill:analytics-responsive-capture
//   npm run drill:analytics-responsive-capture -- --engine=webkit
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXMARK_DRILL_EVIDENCE_DIR (default a temp dir).

import { mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { launchApp } from "./lib.mjs";

const WIDTHS = [390, 640, 880, 1120];
const HEIGHT = 900;
const EVIDENCE_DIR = process.env.OXMARK_DRILL_EVIDENCE_DIR || join(tmpdir(), "oxagent-analytics-responsive");

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const log = (...a) => console.log("[analytics-responsive]", ...a);

// A pair of rects overlaps only when both axes share more than a pixel — the
// 8px KPI grid gap and fractional layout pixels must not read as a collision.
const rectsIntersect = (a, b) =>
  Math.min(a.right, b.right) - Math.max(a.left, b.left) > 1 &&
  Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top) > 1;

const measure = (page) =>
  page.evaluate(() => {
    const tab = [...document.querySelectorAll('[data-action="center-tab"][data-tab="analytics"]')]
      .find((b) => b.getAttribute("aria-pressed") === "true");
    const panel = document.querySelector("#transcript .benchmark-panel");
    const bounds = (element) => {
      const rect = element.getBoundingClientRect();
      return {
        left: Math.round(rect.left),
        right: Math.round(rect.right),
        top: Math.round(rect.top),
        bottom: Math.round(rect.bottom),
        width: Math.round(rect.width),
        height: Math.round(rect.height),
      };
    };
    // Content wider than its own box is clipped; an ellipsis makes that
    // truncation intentional (the head/tooltip carries the full value), so
    // clipped text without text-overflow:ellipsis is the regression we gate.
    const measured = (element, label) => {
      const style = getComputedStyle(element);
      return {
        label,
        rect: bounds(element),
        clipped: element.scrollWidth > element.clientWidth + 1,
        textOverflow: style.textOverflow,
        overflowX: style.overflowX,
      };
    };
    const measureAll = (selector, prefix) =>
      panel ? [...panel.querySelectorAll(selector)].map((el, i) => measured(el, `${prefix}[${i}]`)) : [];
    return {
      viewport: window.innerWidth,
      tabActive: Boolean(tab),
      panel: panel ? bounds(panel) : null,
      kpis: measureAll(".analytics-kpis > div", "kpi"),
      cardHeads: measureAll(".card-head", "card-head"),
      freshness: measureAll(".analytics-freshness", "freshness"),
    };
  });

async function main() {
  const { browser, page } = await launchApp("");
  try {
    mkdirSync(EVIDENCE_DIR, { recursive: true });
    await page.emulateMedia({ reducedMotion: "reduce" });
    // The tab choice persists across viewport changes (no reload), so boot it
    // once at the default width and then walk the stops on the same live app.
    await page.locator('[data-action="center-tab"][data-tab="analytics"]').click();
    await page.waitForSelector("#transcript .benchmark-panel", { timeout: 30000 });
    // Analytics is the heaviest lazy load; let its telemetry fetch and fonts
    // settle before the first capture so the frame is representative.
    await page.waitForTimeout(1500);

    for (const width of WIDTHS) {
      await page.setViewportSize({ width, height: HEIGHT });
      await page.waitForTimeout(600);
      const geom = await measure(page);
      check(`${width}px: the Analytics tab is still selected`, geom.tabActive, JSON.stringify(geom));
      check(`${width}px: the analytics surface is mounted`, Boolean(geom.panel && geom.panel.width > 0), JSON.stringify(geom));
      check(`${width}px: the analytics surface fits the viewport`, geom.panel && geom.panel.right <= geom.viewport + 1, JSON.stringify(geom));

      // Empty geometry would make the assertions below pass vacuously.
      check(
        `${width}px: analytics KPI tiles and card heads were measured`,
        geom.kpis.length > 0 && geom.cardHeads.length > 0,
        `kpis=${geom.kpis.length} cardHeads=${geom.cardHeads.length}`,
      );

      const overlapping = [];
      for (let i = 0; i < geom.kpis.length; i += 1) {
        for (let j = i + 1; j < geom.kpis.length; j += 1) {
          if (rectsIntersect(geom.kpis[i].rect, geom.kpis[j].rect)) overlapping.push(`${i}/${j}`);
        }
      }
      check(
        `${width}px: no sibling KPI tiles overlap`,
        overlapping.length === 0,
        overlapping.length ? `overlapping KPI pairs: ${overlapping.join(", ")}; ${JSON.stringify(geom.kpis)}` : "",
      );

      const outside = Boolean(geom.panel)
        ? geom.cardHeads.filter((head) => head.rect.right > geom.panel.right + 1 || head.rect.left < geom.panel.left - 1)
        : geom.cardHeads;
      check(
        `${width}px: no card head extends past the analytics panel`,
        Boolean(geom.panel) && outside.length === 0,
        outside.length ? `outside the panel: ${JSON.stringify(outside)}; panel ${JSON.stringify(geom.panel)}` : "",
      );

      const clipped = [...geom.kpis, ...geom.cardHeads, ...geom.freshness].filter(
        (element) => element.clipped && element.textOverflow !== "ellipsis",
      );
      check(
        `${width}px: no clipped analytics text without an ellipsis`,
        clipped.length === 0,
        clipped.length ? `clipped without ellipsis: ${JSON.stringify(clipped)}` : "",
      );

      const output = join(EVIDENCE_DIR, `analytics-${width}.png`);
      await page.screenshot({ path: output });
      log(`captured ${width}x${HEIGHT} → ${output} (surface ${geom.panel?.width}x${geom.panel?.height})`);
    }
  } finally {
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  log(`${results.length - failed.length}/${results.length} checks passed`);
  if (failed.length) throw new Error(`${failed.length} check(s) failed`);
  console.log("LIVE VALIDATION PASSED");
}

main().catch((error) => {
  console.error("[analytics-responsive] FAILED:", error.message);
  process.exit(1);
});
