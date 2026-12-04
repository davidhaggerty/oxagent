#!/usr/bin/env node
// Drill: the benchmark Storage modal's destructive preview (bench-ux cycle
// 18). The modal arms a Purge button from a dry-run preview, and the preview
// is a SNAPSHOT: it carries the scope + cutoff it was computed from, the
// purge acts on that snapshot, and an edit to the scope or the number
// invalidates the preview — the destructive gate is re-earned by a fresh
// preview. The drill pins that contract: the preview names what it computed
// and arms the purge, an edit to the cutoff or the scope disarms it (with
// the modal saying why), a fresh preview re-arms it, and the drill never
// purges a run.
//
// The contract this drill pins: the destructive button is armed only while
// the form still matches the preview on screen. An edit to the scope or the
// number disarms it (the gate is re-earned by a fresh preview), and the modal
// says so.
//
// Usage:
//   npm run drill:benchmark-storage
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXAGENT_DB_PATH (the gateway's sqlite DB — the drill seeds one
//      backdated terminal run so the age-scoped preview has a candidate).

import { execSync } from "node:child_process";
import { launchApp, probeGateway } from "./lib.mjs";

const DB_PATH = process.env.OXAGENT_DB_PATH || "";
if (!DB_PATH) throw new Error("OXAGENT_DB_PATH is required (the gateway's sqlite DB)");

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const log = (...a) => console.log("[benchmark-storage]", ...a);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const RUN_ID = "bench-ux-storage-probe";
const BENCH = "bench-ux-reading";
// 90 days back: older than the modal's default 30-day cutoff, so the seeded
// run is a real candidate for the age-scoped preview.
const STAMP = new Date(Date.now() - 90 * 24 * 3600 * 1000).toISOString();

const sql = (statement) => execSync(`sqlite3 "${DB_PATH}" "${statement}"`, { encoding: "utf8" });

const seedRun = () => {
  sql(
    `INSERT OR REPLACE INTO benchmark_runs (run_id, benchmark_id, status, target_agents_json, started_at, finished_at, score, passed, failed, metadata_json, created_at, updated_at) ` +
      `VALUES ('${RUN_ID}', '${BENCH}', 'complete', json_array('local'), '${STAMP}', '${STAMP}', 1, 1, 0, json_object('seeded', 1), '${STAMP}', '${STAMP}');`,
  );
};

const dropRun = () => {
  try {
    sql(`DELETE FROM benchmark_runs WHERE run_id='${RUN_ID}';`);
  } catch {
    /* the row may already be gone */
  }
};

const modalState = (page) =>
  page.evaluate(() => {
    const form = document.querySelector('#modal form[data-form="storage-purge"]');
    if (!form) return { open: false };
    const preview = form.querySelector(".storage-preview");
    const stale = form.querySelector("[data-storage-stale]");
    return {
      open: true,
      days: form.querySelector('[name="days"]')?.value ?? "",
      keep: form.querySelector('[name="keep"]')?.value ?? "",
      scope: form.querySelector('[name="scope"]')?.value ?? "",
      previewText: (preview?.textContent || "").replace(/\s+/g, " ").trim(),
      staleText: (stale?.textContent || "").replace(/\s+/g, " ").trim(),
      armed: !!form.querySelector('[data-action="purge-storage-runs"]'),
      purgeLabel: (form.querySelector('[data-action="purge-storage-runs"]')?.textContent || "").trim(),
    };
  });

const main = async () => {
  await probeGateway();
  dropRun();
  seedRun();

  const { browser, page } = await launchApp();
  try {
    // ── 1. The Storage affordance is reachable: the Benchmarks tab's header
    // carries it once the suite has runs.
    await page.locator('[data-action="center-tab"][data-tab="benchmarks"]').click();
    await page.waitForTimeout(1200);
    const storageButton = page.locator('[data-action="open-storage"]').first();
    check("the Benchmarks tab offers the Storage affordance", (await storageButton.count()) > 0);

    await storageButton.click();
    await page.waitForSelector('#modal form[data-form="storage-purge"]', { timeout: 10000 });
    await page.waitForTimeout(300);

    // ── 2. The preview states what it computed and arms the purge.
    await page.locator('#modal input[name="days"]').fill("30");
    await page.locator('#modal form[data-form="storage-purge"] button[type="submit"]').click();
    await page.waitForSelector("#modal .storage-preview", { timeout: 15000 });
    await page.waitForTimeout(400);
    const previewed = await modalState(page);
    check(
      "the preview names the count and the cutoff it was computed from",
      /1 terminal run would be purged/i.test(previewed.previewText) && /older than 30 days/i.test(previewed.previewText),
      previewed.previewText,
    );
    check("the preview arms the destructive button", previewed.armed, previewed.purgeLabel);

    // ── 3. Editing the cutoff after a preview disarms the purge: the field's
    // new value and the set the purge takes must be the same thing.
    await page.locator('#modal input[name="days"]').fill("7");
    await page.waitForTimeout(400);
    const edited = await modalState(page);
    check(
      "editing the cutoff disarms the purge (the gate is re-earned)",
      !edited.armed,
      `armed=${edited.armed} preview="${edited.previewText}"`,
    );
    check(
      "the modal says the preview disagrees with the form",
      /preview again/i.test(edited.staleText),
      `stale="${edited.staleText}"`,
    );

    // ── 4. A fresh preview re-arms it, and the new cutoff is the one the
    // preview names.
    await page.locator('#modal form[data-form="storage-purge"] button[type="submit"]').click();
    await page.waitForSelector("#modal .storage-preview", { timeout: 15000 });
    await page.waitForTimeout(400);
    const repreviewed = await modalState(page);
    check(
      "a fresh preview re-arms the purge and names the new cutoff",
      repreviewed.armed && /older than 7 days/i.test(repreviewed.previewText),
      `armed=${repreviewed.armed} preview="${repreviewed.previewText}"`,
    );

    // ── 5. Switching the scope is an edit too: the armed button goes.
    await page.locator('#modal select[name="scope"]').selectOption("keep");
    await page.waitForTimeout(400);
    const rescoped = await modalState(page);
    check("switching the scope disarms the purge", !rescoped.armed, `armed=${rescoped.armed}`);

    // ── 6. The drill never purges: the seeded run is still there.
    const stillThere = sql(`SELECT COUNT(*) FROM benchmark_runs WHERE run_id='${RUN_ID}';`).trim();
    check("the drill never purges a run", stillThere === "1", `rows=${stillThere}`);
  } finally {
    dropRun();
    await browser.close().catch(() => {});
  }

  const failed = results.filter((r) => !r.ok);
  if (failed.length) {
    console.error(`\n${failed.length} check(s) failed`);
    process.exit(1);
  }
  log("LIVE VALIDATION PASSED");
};

await main();
