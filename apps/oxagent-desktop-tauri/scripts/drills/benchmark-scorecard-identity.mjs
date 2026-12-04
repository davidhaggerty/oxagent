#!/usr/bin/env node
// Drill: the scorecard's header names the run it shows.
// The scorecard IS the run detail the operator opens for every run — and its
// header named the SUITE (or the label), never the model the run measured or
// when it started. Two runs of one suite therefore carried the same header,
// and the facts that tell them apart (the model, the start) were nowhere in
// it. The run card and the comparison already name them.
//
// The contract this drill pins: the scorecard's header names the model the
// run measured and when it started.
//
// Usage:
//   npm run drill:benchmark-scorecard-identity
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
const log = (...a) => console.log("[benchmark-scorecard-identity]", ...a);

const SUITE = "bench-ux-scorecard-probe";
const RUN_ID = "bench-ux-scorecard-run";
const MODEL = "probe-model-epsilon";
const STAMP = new Date(Date.now() - 3600 * 1000).toISOString();

const sql = (statement) => execSync(`sqlite3 "${DB_PATH}" "${statement}"`, { encoding: "utf8" });

const api = (path, options = {}) =>
  fetch(`${GATEWAY}${path}`, {
    ...options,
    headers: { "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}`, ...(options.headers || {}) },
  });

const definition = {
  benchmark_id: SUITE,
  name: "Scorecard probe",
  description: "A suite whose run's scorecard header must name the run.",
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

    // Open the run's scorecard (the card's primary action).
    await card.locator('[data-action="scorecard"]').first().click();
    await page.waitForTimeout(1200);

    const header = await page.evaluate(() => ({
      title: (document.querySelector(".chat-title")?.textContent || "").trim(),
      meta: (document.querySelector(".chat-heading .meta")?.textContent || "").replace(/\s+/g, " ").trim(),
    }));
    check("the scorecard's header names the model the run measured", header.meta.includes(MODEL), JSON.stringify(header));
    check("the scorecard's header says when the run started", /started/i.test(header.meta), JSON.stringify(header));
    check("the scorecard's header still names the run", header.title.includes(SUITE), JSON.stringify(header));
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
