#!/usr/bin/env node
// Drill: the benchmark suite's "Delete runs…" unlock.
// The definition drill-in offers "Delete runs…" to a suite that has runs,
// and its confirm promises: "Every run of “X” will be permanently deleted
// … The suite itself stays and becomes editable." The gateway has the route
// that does exactly that — DELETE /api/v1/benchmarks/:id/runs — but the
// desktop action called the DEFINITION route, so the unlock destroyed the
// authored suite (its tasks, prompts, scoring rules) while promising to keep
// it.
//
// The contract this drill pins: after the unlock, the suite is still there,
// its runs are gone, and it is editable again.
//
// Usage:
//   npm run drill:benchmark-unlock
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXAGENT_DB_PATH (the gateway's sqlite DB — the drill seeds one
//      terminal run so the suite reads as locked).

import { execSync } from "node:child_process";
import { launchApp, probeGateway, GATEWAY, TOKEN } from "./lib.mjs";

const DB_PATH = process.env.OXAGENT_DB_PATH || "";
if (!DB_PATH) throw new Error("OXAGENT_DB_PATH is required (the gateway's sqlite DB)");

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const log = (...a) => console.log("[benchmark-unlock]", ...a);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const SUITE = "bench-ux-unlock-probe";
const RUN_ID = "bench-ux-unlock-run";
const PROMPT = "Say hello to the unlock probe.";
const STAMP = new Date(Date.now() - 90 * 24 * 3600 * 1000).toISOString();

const sql = (statement) => execSync(`sqlite3 "${DB_PATH}" "${statement}"`, { encoding: "utf8" });

const api = (path, options = {}) =>
  fetch(`${GATEWAY}${path}`, {
    ...options,
    headers: { "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}`, ...(options.headers || {}) },
  });

const definition = {
  benchmark_id: SUITE,
  name: "Unlock probe",
  description: "A suite whose run history is deleted to unlock editing.",
  version: 1,
  created_at: STAMP,
  updated_at: STAMP,
  tasks: [
    {
      task_id: `${SUITE}:only`,
      benchmark_id: SUITE,
      name: "only task",
      ordinal: 1,
      prompt: PROMPT,
      fixture_kind: "inline",
      allowed_tools: [],
      allowed_skills: [],
      verification_commands: [],
      scoring_rules: { expected_contains: "Hello" },
      max_iterations: 1,
      timeout_seconds: 120,
      protected_paths: [".git"],
      command_policy: [],
      network_policy: { enabled: false },
      created_at: STAMP,
      updated_at: STAMP,
    },
  ],
};

const seedRun = () => {
  sql(
    `INSERT OR REPLACE INTO benchmark_runs (run_id, benchmark_id, status, target_agents_json, started_at, finished_at, score, passed, failed, metadata_json, created_at, updated_at) ` +
      `VALUES ('${RUN_ID}', '${SUITE}', 'complete', json_array('local'), '${STAMP}', '${STAMP}', 1, 1, 0, json_object('seeded', 1), '${STAMP}', '${STAMP}');`,
  );
};

const dropRun = () => {
  try {
    sql(`DELETE FROM benchmark_runs WHERE run_id='${RUN_ID}';`);
  } catch {
    /* the row may already be gone */
  }
};

const dropSuite = async () => {
  await api(`/api/v1/benchmarks/${SUITE}`, { method: "DELETE" }).catch(() => null);
};

const suiteRuns = async () => {
  const res = await api(`/api/v1/benchmark-runs?benchmark_id=${SUITE}`).catch(() => null);
  const body = await res?.json().catch(() => null);
  const runs = body?.runs || body || [];
  return Array.isArray(runs) ? runs : [];
};

const main = async () => {
  await probeGateway();
  await dropSuite();
  dropRun();
  await api("/api/v1/benchmarks", { method: "POST", body: JSON.stringify({ benchmark: definition }) });
  seedRun();

  const { browser, page } = await launchApp();
  try {
    // ── 1. A suite with runs reads as locked, and its kebab offers the
    // unlock.
    await page.locator('[data-action="center-tab"][data-tab="benchmarks"]').click();
    await page.waitForTimeout(1500);
    const card = page.locator(`[data-context="benchmark-definition"][data-benchmark="${SUITE}"]`);
    check("the suite's card is on the Benchmarks tab", (await card.count()) > 0);
    const locked = await card.locator(".lock-badge").count();
    check("the suite reads as locked (it has runs)", locked > 0);
    await card.locator('[data-action="toggle-card-menu"]').first().click();
    await page.waitForTimeout(300);
    const unlockItem = page.locator(`#modal [data-action="delete-benchmark-runs"], .card-menu [data-action="delete-benchmark-runs"]`);
    const unlockInMenu = (await unlockItem.count()) > 0;
    if (!unlockInMenu) {
      // The kebab renders inline (not in the modal slot) — count it there too.
      const inline = await page.locator(`[data-action="delete-benchmark-runs"][data-benchmark="${SUITE}"]`).count();
      check("the locked suite offers the 'Delete runs…' unlock", inline > 0);
      await page.locator(`[data-action="delete-benchmark-runs"][data-benchmark="${SUITE}"]`).first().click();
    } else {
      check("the locked suite offers the 'Delete runs…' unlock", true);
      await unlockItem.first().click();
    }
    await page.waitForSelector('#modal form[data-form="confirm"]', { timeout: 10000 });
    await page.waitForTimeout(300);

    // ── 2. The confirm states what the unlock promises: the runs go, the
    // suite stays.
    const confirmText = (await page.locator("#modal").innerText()).replace(/\s+/g, " ");
    check(
      "the confirm promises the suite itself stays",
      /suite itself stays/i.test(confirmText),
      confirmText.slice(0, 200),
    );

    // ── 3. Confirm it.
    await page.locator('#modal form[data-form="confirm"] button[type="submit"]').click();
    await page.waitForTimeout(2500);

    // ── 4. The suite is still there, its runs are gone, and it is editable
    // again — the promise the confirm made.
    const after = await api(`/api/v1/benchmarks/${SUITE}`);
    check("the suite survives the unlock", after.status === 200, `GET /api/v1/benchmarks/${SUITE} → ${after.status}`);
    const runs = await suiteRuns();
    check("the suite's runs are gone", runs.length === 0, `runs=${runs.length}`);
    const editModal = await page.locator('#modal form[data-form="benchmark"]').count();
    check("the unlocked suite opens in the editor", editModal > 0);
    if (editModal > 0) {
      const prompt = await page.locator('#modal textarea[name="task-prompt"]').first().inputValue().catch(() => "");
      check("the editor holds the suite's task", prompt === PROMPT, `prompt="${prompt}"`);
    }
  } finally {
    await dropSuite();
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
