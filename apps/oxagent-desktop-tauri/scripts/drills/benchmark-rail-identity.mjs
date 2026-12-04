#!/usr/bin/env node
// Drill: the bench RAIL names the run it holds. The rail
// is the one list the operator reads to pick a run — run → cells — and its run
// head had its OWN copy of the run's identity: the operator's label, else the
// SUITE, else the id. So every unlabelled run of a suite wore the suite's
// name: two runs of one suite read the same in the rail, one screen away from
// the comparison, which names them by the model they measured.
//
// The contract this drill pins: a rail run head names the run the way every
// other surface names it (the operator's label, else the model, else the
// suite).
//
// Usage:
//   npm run drill:benchmark-rail-identity
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXAGENT_DB_PATH (the gateway's sqlite DB — the drill seeds three runs so
//      the rail has heads to read).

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
const log = (...a) => console.log("[benchmark-rail-identity]", ...a);

const SUITE = "bench-ux-rail-probe";
const TASK = `${SUITE}:rail-task`;
const MODEL_A = "probe-model-alpha";
const MODEL_B = "probe-model-beta";
const LABELLED = "after-fix";
const RUNS = [
  { id: "rail-probe-run-a", model: MODEL_A, target: "alpha", label: null, minutes: 90 },
  { id: "rail-probe-run-b", model: MODEL_B, target: "beta", label: null, minutes: 60 },
  { id: "rail-probe-run-c", model: MODEL_A, target: "alpha", label: LABELLED, minutes: 30 },
];
const stamp = (minutesAgo) => new Date(Date.now() - minutesAgo * 60 * 1000).toISOString();

const sql = (statement) => execSync(`sqlite3 "${DB_PATH}" "${statement}"`, { encoding: "utf8" });

const api = (path, options = {}) =>
  fetch(`${GATEWAY}${path}`, {
    ...options,
    headers: { "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}`, ...(options.headers || {}) },
  });

const definition = {
  benchmark_id: SUITE,
  name: "Rail probe",
  description: "A suite with one task and three runs.",
  version: 1,
  created_at: stamp(120),
  updated_at: stamp(120),
  tasks: [
    {
      task_id: TASK,
      benchmark_id: SUITE,
      name: "rail task",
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

const seedRun = (run) => {
  const at = stamp(run.minutes);
  sql(
    `INSERT OR REPLACE INTO benchmark_runs (run_id, benchmark_id, status, target_agents_json, started_at, finished_at, score, passed, failed, metadata_json, created_at, updated_at, label) ` +
      `VALUES ('${run.id}', '${SUITE}', 'complete', json_array('${run.target}'), '${at}', '${at}', 1, 1, 0, json_object('samples', 1), '${at}', '${at}', ${run.label ? `'${run.label}'` : "NULL"});`,
  );
  sql(
    `INSERT OR REPLACE INTO benchmark_task_runs (task_run_id, run_id, task_id, target_agent, selected_agent, model, status, score, passed, duration_ms, prompt_tokens, completion_tokens, total_tokens, created_at, updated_at) ` +
      `VALUES ('${run.id}-cell', '${run.id}', '${TASK}', '${run.target}', '${run.target}', '${run.model}', 'passed', 1, 1, 1200, 10, 20, 30, '${at}', '${at}');`,
  );
};

const dropRuns = () => {
  for (const run of RUNS) {
    try {
      sql(`DELETE FROM benchmark_task_runs WHERE run_id='${run.id}';`);
      sql(`DELETE FROM benchmark_runs WHERE run_id='${run.id}';`);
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
  for (const run of RUNS) seedRun(run);

  const { browser, page } = await launchApp();
  try {
    await page.locator('[data-action="center-tab"][data-tab="benchmarks"]').click();
    await page.waitForTimeout(2000);

    const heads = await page
      .locator(".bench-rail-run-head strong")
      .evaluateAll((nodes) => nodes.map((n) => (n.textContent || "").trim()));
    log("rail heads:", JSON.stringify(heads));

    check("the rail lists a head per seeded run", heads.length >= 3, `heads=${JSON.stringify(heads)}`);
    // Every head names the RUN it holds: the operator's label, else the model.
    const named = heads.filter((head) => head === LABELLED || head === MODEL_A || head === MODEL_B).length;
    check("every rail head names the run it holds", named === heads.length, `heads=${JSON.stringify(heads)}`);
    // The two runs of one suite are told apart — by their labels, their
    // models, or their identity: never by the suite they share.
    check(
      "no two rail heads wear the same name",
      new Set(heads).size === heads.length,
      `heads=${JSON.stringify(heads)}`,
    );
    check("the operator's own label names its run", heads.includes(LABELLED), `heads=${JSON.stringify(heads)}`);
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
