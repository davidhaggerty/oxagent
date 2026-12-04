#!/usr/bin/env node
// Drill: a destructive confirm names its target. The run
// card's Delete opens a confirm sheet that said only "This benchmark run and
// its scorecard will be permanently deleted" — on the lab panel, where the
// operator sees MANY runs, and with no identifier anywhere in the sheet. The
// suite's delete names its id; the run's named nothing.
//
// The contract this drill pins: the sheet names the run it is about to
// delete — the model it measured (and the suite, and when it started) — and
// the drill never confirms the delete.
//
// Usage:
//   npm run drill:benchmark-run-delete
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXAGENT_DB_PATH (the gateway's sqlite DB — the drill seeds one run).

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
const log = (...a) => console.log("[benchmark-run-delete]", ...a);

const SUITE = "bench-ux-delete-probe";
const RUN_ID = "bench-ux-delete-run";
const MODEL = "probe-model-delta";
const STAMP = new Date(Date.now() - 60000).toISOString();

const sql = (statement) => execSync(`sqlite3 "${DB_PATH}" "${statement}"`, { encoding: "utf8" });

const api = (path, options = {}) =>
  fetch(`${GATEWAY}${path}`, {
    ...options,
    headers: { "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}`, ...(options.headers || {}) },
  });

const definition = {
  benchmark_id: SUITE,
  name: "Delete probe",
  description: "A suite whose run's delete sheet must name the run.",
  version: 1,
  created_at: STAMP,
  updated_at: STAMP,
  tasks: [
    {
      task_id: `${SUITE}:only`,
      benchmark_id: SUITE,
      name: "only task",
      ordinal: 1,
      prompt: "Say hello.",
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
      `VALUES ('${RUN_ID}', '${SUITE}', 'complete', json_array('local'), '${STAMP}', '${STAMP}', 1, 1, 0, json_object('samples', 1), '${STAMP}', '${STAMP}');`,
  );
  sql(
    `INSERT OR REPLACE INTO benchmark_task_runs (task_run_id, run_id, task_id, target_agent, selected_agent, model, status, score, passed, duration_ms, prompt_tokens, completion_tokens, total_tokens, created_at, updated_at) ` +
      `VALUES ('${RUN_ID}-only', '${RUN_ID}', '${SUITE}:only', 'local', 'local', '${MODEL}', 'passed', 1, 1, 1200, 10, 20, 30, '${STAMP}', '${STAMP}');`,
  );
};

const dropRun = () => {
  try {
    sql(`DELETE FROM benchmark_task_runs WHERE run_id='${RUN_ID}';`);
    sql(`DELETE FROM benchmark_runs WHERE run_id='${RUN_ID}';`);
  } catch {
    /* the rows may already be gone */
  }
};

const dropSuite = async () => {
  await api(`/api/v1/benchmarks/${SUITE}`, { method: "DELETE" }).catch(() => null);
};

const main = async () => {
  await probeGateway();
  await dropSuite();
  dropRun();
  await api("/api/v1/benchmarks", { method: "POST", body: JSON.stringify({ benchmark: definition }) });
  seedRun();

  const { browser, page } = await launchApp();
  try {
    await page.locator('[data-action="center-tab"][data-tab="benchmarks"]').click();
    await page.waitForTimeout(1800);
    const card = page.locator(`[data-context="benchmark-run"][data-run="${RUN_ID}"]`);
    check("the seeded run is on the Benchmarks tab", (await card.count()) > 0);

    // Open the run card's kebab and take Delete.
    await card.locator('[data-action="toggle-card-menu"]').first().click();
    await page.waitForTimeout(300);
    await page.locator(`[data-action="delete-benchmark-run"][data-run="${RUN_ID}"]`).first().click();
    await page.waitForSelector('#modal form[data-form="confirm"]', { timeout: 10000 });
    await page.waitForTimeout(300);

    // ── The contract: the sheet names the run it deletes.
    const sheet = (await page.locator("#modal").innerText()).replace(/\s+/g, " ");
    check("the confirm names the model the run measured", sheet.includes(MODEL), sheet.slice(0, 220));
    check("the confirm names the suite the run belongs to", sheet.includes(SUITE), sheet.slice(0, 220));

    // ── The drill never confirms the delete: the run is still there.
    await page.keyboard.press("Escape");
    await page.waitForTimeout(400);
    const stillThere = sql(`SELECT COUNT(*) FROM benchmark_runs WHERE run_id='${RUN_ID}';`).trim();
    check("the drill never deletes the run", stillThere === "1", `rows=${stillThere}`);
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
