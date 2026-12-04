#!/usr/bin/env node
// Drill: the gallery names the RUN it shows. The gallery —
// "This task across runs", the side-by-side the scorecard's task row opens with
// one click — named each column with its OWN copy of the run's identity: the
// cell's model first, the operator's run label third. So two runs of one model
// wore the SAME column head, and the operator's own labels vanished one screen
// after the comparison had shown them.
//
// The contract this drill pins: every gallery column names the run the way the
// comparison names it (the operator's label, else the model, else the suite),
// and the model stays visible beside the name.
//
// Usage:
//   npm run drill:benchmark-gallery-identity
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXAGENT_DB_PATH (the gateway's sqlite DB — the drill seeds two runs so
//      the gallery has columns to read).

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
const log = (...a) => console.log("[benchmark-gallery-identity]", ...a);

const SUITE = "bench-ux-gallery-probe";
const TASK = `${SUITE}:gallery-task`;
const RUN_A = "bench-ux-gallery-run-a";
const RUN_B = "bench-ux-gallery-run-b";
const LABEL_A = "baseline";
const LABEL_B = "after-fix";
const MODEL = "probe-model-zeta";
const stamp = (minutesAgo) => new Date(Date.now() - minutesAgo * 60 * 1000).toISOString();

const sql = (statement) => execSync(`sqlite3 "${DB_PATH}" "${statement}"`, { encoding: "utf8" });

const api = (path, options = {}) =>
  fetch(`${GATEWAY}${path}`, {
    ...options,
    headers: { "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}`, ...(options.headers || {}) },
  });

const definition = {
  benchmark_id: SUITE,
  name: "Gallery probe",
  description: "A suite two runs of, on one task.",
  version: 1,
  created_at: stamp(120),
  updated_at: stamp(120),
  tasks: [
    {
      task_id: TASK,
      benchmark_id: SUITE,
      name: "gallery task",
      ordinal: 1,
      prompt: "Say READY.",
      allowed_tools: ["read"],
      allowed_skills: [],
      verification_commands: [],
      scoring_rules: { expected_contains: "READY" },
      max_iterations: 1,
      timeout_seconds: 60,
      protected_paths: [],
      command_policy: [],
      network_policy: { enabled: false },
      created_at: stamp(120),
      updated_at: stamp(120),
    },
  ],
};

const seedRun = (runId, label, minutesAgo) => {
  const at = stamp(minutesAgo);
  sql(
    `INSERT OR REPLACE INTO benchmark_runs (run_id, benchmark_id, status, target_agents_json, started_at, finished_at, score, passed, failed, metadata_json, created_at, updated_at, label) ` +
      `VALUES ('${runId}', '${SUITE}', 'complete', json_array('local'), '${at}', '${at}', 1, 1, 0, json_object('samples', 1), '${at}', '${at}', '${label}');`,
  );
  sql(
    `INSERT OR REPLACE INTO benchmark_task_runs (task_run_id, run_id, task_id, target_agent, selected_agent, model, status, score, passed, duration_ms, prompt_tokens, completion_tokens, total_tokens, created_at, updated_at) ` +
      `VALUES ('${runId}-cell', '${runId}', '${TASK}', 'local', 'local', '${MODEL}', 'passed', 1, 1, 1200, 10, 20, 30, '${at}', '${at}');`,
  );
};

const dropRuns = () => {
  for (const runId of [RUN_A, RUN_B]) {
    try {
      sql(`DELETE FROM benchmark_task_runs WHERE run_id='${runId}';`);
      sql(`DELETE FROM benchmark_runs WHERE run_id='${runId}';`);
    } catch {
      /* the rows may already be gone */
    }
  }
};

const dropSuite = async () => {
  await api(`/api/v1/benchmarks/${SUITE}`, { method: "DELETE" }).catch(() => null);
};

const main = async () => {
  await probeGateway();
  await dropSuite();
  dropRuns();
  await api("/api/v1/benchmarks", { method: "POST", body: JSON.stringify({ benchmark: definition }) });
  // Two runs of ONE model, the operator's own labels apart: the case the
  // gallery could not tell apart.
  seedRun(RUN_A, LABEL_A, 90);
  seedRun(RUN_B, LABEL_B, 30);

  const { browser, page } = await launchApp();
  try {
    await page.locator('[data-action="center-tab"][data-tab="benchmarks"]').click();
    await page.waitForTimeout(1800);

    // ── 1. Open a run's scorecard, then the task row's side-by-side.
    const runCard = page.locator(`[data-context="benchmark-run"][data-run="${RUN_A}"]`);
    check("the seeded run is on the Benchmarks tab", (await runCard.count()) > 0);
    await runCard.locator('[data-action="scorecard"]').first().click();
    await page.waitForTimeout(1200);
    const compare = page.locator(
      `[data-action="compare-task-artifacts"][data-benchmark="${SUITE}"][data-task-id="${TASK}"]`,
    );
    check("the task row offers the side-by-side", (await compare.count()) > 0);
    await compare.first().click();
    await page.waitForTimeout(1500);

    // ── 2. The columns name their runs.
    const heads = await page.locator(".artifact-column figcaption").allInnerTexts();
    check("the gallery opened with a column per run", heads.length === 2, `heads=${JSON.stringify(heads)}`);
    const named = heads.filter((head) => head.includes(LABEL_A) || head.includes(LABEL_B)).length;
    check("every column names the run it holds", named === heads.length, `heads=${JSON.stringify(heads)}`);
    check(
      "the two runs of one model are told apart",
      heads.length === 2 && heads[0] !== heads[1],
      `heads=${JSON.stringify(heads)}`,
    );
    // ── 3. The model stays visible — the gallery's axis.
    const withModel = heads.filter((head) => head.includes(MODEL)).length;
    check("every column still names the model it measured", withModel === heads.length, `heads=${JSON.stringify(heads)}`);
  } finally {
    await dropSuite();
    dropRuns();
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
