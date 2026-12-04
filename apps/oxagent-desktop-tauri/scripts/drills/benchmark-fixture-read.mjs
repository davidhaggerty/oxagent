#!/usr/bin/env node
// Drill: a task's FIXTURE is readable. The author picks
// The fixture and the runner
// uses it — but no READ surface showed it: the definition drill-in's task
// rows and the scorecard's expanded task panel both listed the prompt, the
// scoring, the tools, the skills, and the limits, and never WHERE the task
// ran. An operator reading "the answer didn't include X" could not see
// which workspace the agent was in.
//
// The contract this drill pins: both read surfaces name the task's fixture.
//
// Usage:
//   npm run drill:benchmark-fixture-read
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXAGENT_DB_PATH (the gateway's sqlite DB — the drill seeds one run so
//      the scorecard has a task row to open).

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
const log = (...a) => console.log("[benchmark-fixture-read]", ...a);

const SUITE = "bench-ux-fixture-probe";
const RUN_ID = "bench-ux-fixture-run";
const FIXTURE = "fixtures/python-coding-project";
const MODEL = "probe-model-zeta";
const STAMP = new Date(Date.now() - 3600 * 1000).toISOString();

const sql = (statement) => execSync(`sqlite3 "${DB_PATH}" "${statement}"`, { encoding: "utf8" });

const api = (path, options = {}) =>
  fetch(`${GATEWAY}${path}`, {
    ...options,
    headers: { "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}`, ...(options.headers || {}) },
  });

const definition = {
  benchmark_id: SUITE,
  name: "Fixture probe",
  description: "A suite whose task runs in a workspace fixture.",
  version: 1,
  created_at: STAMP,
  updated_at: STAMP,
  tasks: [
    {
      task_id: `${SUITE}:workspace-task`,
      benchmark_id: SUITE,
      name: "workspace task",
      ordinal: 1,
      prompt: "Fix the failing test.",
      fixture_kind: "workspace",
      fixture_ref: FIXTURE,
      allowed_tools: ["read"],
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
      `VALUES ('${RUN_ID}-task', '${RUN_ID}', '${SUITE}:workspace-task', 'local', 'local', '${MODEL}', 'passed', 1, 1, 1200, 10, 20, 30, '${STAMP}', '${STAMP}');`,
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

    // ── 1. The definition drill-in (the read-only view of a suite) names the
    // task's fixture.
    const card = page.locator(`[data-context="benchmark-definition"][data-benchmark="${SUITE}"]`);
    check("the suite's card is on the Benchmarks tab", (await card.count()) > 0);
    await card.locator('[data-action="view-benchmark-definition"]').first().click();
    await page.waitForTimeout(1200);
    const definitionText = await page.locator(".task-result-list").innerText().catch(() => "");
    check("the definition's task row names the fixture it runs in", definitionText.includes(FIXTURE), definitionText.slice(0, 240));

    // ── 2. The scorecard's expanded task panel names it too.
    await page.locator('[data-action="back-to-lab"]').first().click();
    await page.waitForTimeout(1200);
    const runCard = page.locator(`[data-context="benchmark-run"][data-run="${RUN_ID}"]`);
    await runCard.locator('[data-action="scorecard"]').first().click();
    await page.waitForTimeout(1200);
    await page.locator(".task-result .task-result-copy").first().click();
    await page.waitForTimeout(1200);
    const panelText = await page.locator(".task-output").innerText().catch(() => "");
    check("the scorecard's task panel names the fixture it ran in", panelText.includes(FIXTURE), panelText.slice(0, 240));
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
