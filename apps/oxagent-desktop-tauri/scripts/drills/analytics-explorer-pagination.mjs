#!/usr/bin/env node
// Drill: analytics all-runs explorer pagination (UI-01). Seeds 160 benchmark
// runs into the isolated gateway DB (4 pages at the explorer's limit of 50:
// 50/50/50/10), then walks the Analytics → Benchmarks "All runs" explorer in
// the real rendered app and asserts the user-visible pagination contract:
//
//   • the requested offsets walk consecutively (0, 50, 100, 150) — never
//     skipping a band of rows between Load-more clicks (UI-01's third-page
//     skip served 0, 50, 150 and stranded rows 100-149 unrendered);
//   • every seeded run is visible exactly once after walking to the end;
//   • a short final page hides Load more and the count drops "more available";
//   • two synchronous Load-more clicks inside the button-disable window fetch
//     the page once (single-flight), not twice.
//
// Seeding goes through sqlite3 into OXAGENT_DB_PATH (row-level truth lane, the
// benchmark-journey convention); cleanup deletes exactly the seeded ids.
//
// Usage:
//   npm run drill:analytics-explorer-pagination
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXAGENT_DB_PATH (required — the seed and the cleanup both need it).

import { chromium } from "playwright-core";
import { launchApp, probeGateway, GATEWAY, TOKEN, DB_PATH } from "./lib.mjs";
import { execSync } from "node:child_process";

const BENCH_ID = "drill-pagination";
const RUN_COUNT = 160; // 3 full pages of 50 + one short page of 10
const LIMIT = 50;

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (...a) => console.log("[explorer-pagination]", ...a);

const runId = (i) => `${BENCH_ID}-run-${String(i).padStart(3, "0")}`;

function seed() {
  // Newest first: updated_at DESC is the explorer's global recency ordering,
  // so run-000 heads page one. 1 s staggering keeps the natural-key index
  // (benchmark_id, started_at, target_agents_json) unique.
  const base = Date.now() - 1000 * (RUN_COUNT + 60);
  const bench = `INSERT INTO benchmarks (benchmark_id, name, description, version, created_at, updated_at)
    VALUES ('${BENCH_ID}', 'Drill: explorer pagination', 'throwaway fixture', 1,
            '${new Date(base).toISOString()}', '${new Date(base).toISOString()}');`;
  const runs = [];
  for (let i = 0; i < RUN_COUNT; i++) {
    const t = new Date(base + (i + 1) * 1000).toISOString();
    runs.push(`INSERT INTO benchmark_runs (run_id, benchmark_id, status, target_agents_json, started_at, finished_at,
      score, passed, failed, metadata_json, created_at, updated_at, label, definition_version)
      VALUES ('${runId(i)}', '${BENCH_ID}', 'complete', '[]', '${t}', '${t}',
      ${((i % 20) / 20).toFixed(2)}, ${i % 7}, ${i % 3}, '{}', '${t}', '${t}', 'drill run ${i}', 1);`);
  }
  execSync(`sqlite3 "${DB_PATH}" "${bench}${runs.join("")}"`);
  log(`seeded ${RUN_COUNT} runs into ${DB_PATH}`);
}

function cleanup() {
  try {
    execSync(`sqlite3 "${DB_PATH}" "DELETE FROM benchmark_runs WHERE benchmark_id='${BENCH_ID}'; DELETE FROM benchmarks WHERE benchmark_id='${BENCH_ID}';"`);
    log("cleaned up seeded rows");
  } catch (e) {
    log(`cleanup failed: ${e.message}`);
  }
}

const main = async () => {
  if (!DB_PATH) {
    throw new Error("OXAGENT_DB_PATH is required — the seed and cleanup write the isolated gateway DB directly");
  }
  await probeGateway();
  seed();
  const { browser, page } = await launchApp(null);
  try {
    // Record the app's list requests through the harness proxy: every
    // /benchmark-runs?... GET with its offset, in order.
    const offsets = [];
    page.on("request", (req) => {
      const url = req.url();
      const marker = url.indexOf("benchmark-runs?");
      if (marker === -1) return;
      const params = new URLSearchParams(url.slice(marker + "benchmark-runs?".length));
      if (Number(params.get("limit")) !== LIMIT) return;
      offsets.push(Number(params.get("offset")));
    });

    const runIdsOnPage = () => page.evaluate(() =>
      [...document.querySelectorAll(".explorer-table tr[data-run]")]
        .map((tr) => tr.getAttribute("data-run"))
    );
    const loadMore = page.locator('[data-action="load-more-analytics-runs"]');

    // Analytics → Benchmarks tab; the All-runs explorer mounts under both the
    // Overview and Explore views.
    await page.locator('[data-action="center-tab"][data-tab="analytics"]').click();
    await page.locator('[data-action="analytics-tab"][data-tab="benchmarks"]').click();
    await page.waitForSelector(".explorer-table tr[data-run]", { timeout: 15000 });
    await page.waitForFunction(() =>
      document.querySelectorAll(".explorer-table tr[data-run]").length >= 50, null, { timeout: 15000 });

    let ids = await runIdsOnPage();
    check("first page renders exactly 50 rows", ids.length === LIMIT, `got ${ids.length}`);
    check("first page requested offset 0 only", JSON.stringify(offsets) === "[0]", JSON.stringify(offsets));
    check("Load more offered after a full first page", await loadMore.count() === 1);

    await loadMore.click();
    await page.waitForFunction(() =>
      document.querySelectorAll(".explorer-table tr[data-run]").length >= 100, null, { timeout: 15000 });
    ids = await runIdsOnPage();
    check("second page appends to 100 rows", ids.length === 100, `got ${ids.length}`);
    check("offsets walk 0, 50 after one Load more", JSON.stringify(offsets) === "[0,50]", JSON.stringify(offsets));

    await loadMore.click();
    await page.waitForFunction(() =>
      document.querySelectorAll(".explorer-table tr[data-run]").length >= 150, null, { timeout: 15000 });
    ids = await runIdsOnPage();
    check("third page appends to 150 rows — no skipped band", ids.length === 150, `got ${ids.length}`);
    check("offsets walk 0, 50, 100 after two Load-mores", JSON.stringify(offsets) === "[0,50,100]", JSON.stringify(offsets));

    // The single-flight window: two synchronous clicks land before the next
    // render can disable the button; the second must fetch nothing.
    await page.evaluate(() => {
      const btn = document.querySelector('[data-action="load-more-analytics-runs"]');
      btn.click();
      btn.click();
    });
    await page.waitForFunction(() =>
      document.querySelectorAll(".explorer-table tr[data-run]").length >= 160, null, { timeout: 15000 });
    await sleep(400); // let any duplicate fetch land if the guard leaked
    ids = await runIdsOnPage();
    check("final short page completes the walk at 160 rows", ids.length === RUN_COUNT, `got ${ids.length}`);
    check("offsets walk 0, 50, 100, 150 — the double-click fetched one page", JSON.stringify(offsets) === "[0,50,100,150]", JSON.stringify(offsets));

    const expected = new Set(Array.from({ length: RUN_COUNT }, (_, i) => runId(i)));
    const unique = new Set(ids);
    check("every seeded run is visible exactly once", ids.length === unique.size && expected.difference(unique).size === 0 && unique.size === expected.size,
      `${unique.size} unique, ${expected.difference(unique).size} missing`);

    const countLabel = await page.locator(".section-heading small").last().textContent().catch(() => "");
    check("count reads '160 shown' with no 'more available'", /160 shown/.test(countLabel) && !/more available/.test(countLabel), countLabel.trim());
    check("short final page hides Load more", await loadMore.count() === 0);

    const failed = results.filter((r) => !r.ok);
    if (failed.length) {
      throw new Error(`${failed.length} check(s) failed`);
    }
    console.log("LIVE VALIDATION PASSED");
  } finally {
    await browser.close().catch(() => {});
    cleanup();
  }
};

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
