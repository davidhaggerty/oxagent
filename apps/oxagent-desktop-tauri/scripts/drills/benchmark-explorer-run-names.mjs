#!/usr/bin/env node
// Drill: the all-runs explorer names each run. The
// explorer's "Run" column carried its own naming rule (the operator's label,
// else the suite id, else the raw run id), so an unlabelled run wore the
// SUITE — the same string the next column shows — and two runs of one suite
// wore the same name in the operator's list of every run.
//
// The contract this drill pins: the explorer names a run the way every other
// run surface does — the operator's own label, else the model the run
// measured, else the suite (the shared run identity).
//
// Usage:
//   npm run drill:benchmark-explorer-run-names
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXAGENT_DB_PATH (the gateway's sqlite DB — the drill seeds two runs).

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
const log = (...a) => console.log("[benchmark-explorer-run-names]", ...a);

const SUITE = "bench-ux-explorer-names-probe";
const TASK = `${SUITE}:explorer-task`;
const RUNS = [
  { id: "explorernames-run-a", model: "probe-model-alpha", target: "alpha", minutes: 90 },
  { id: "explorernames-run-b", model: "probe-model-beta", target: "beta", minutes: 30 },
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
  name: "Explorer names probe",
  description: "A suite two unlabelled runs of, for the all-runs explorer.",
  version: 1,
  created_at: stamp(120),
  updated_at: stamp(120),
  tasks: [
    {
      task_id: TASK,
      benchmark_id: SUITE,
      name: "explorer task",
      ordinal: 1,
      prompt: "Say READY.",
      fixture_kind: "workspace",
      fixture_ref: "fixtures/python-coding-project",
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

// Two runs of ONE suite, both unlabelled, each with its own model: the
// explorer's run column must tell them apart.
const seedRun = (run) => {
  const at = stamp(run.minutes);
  sql(
    `INSERT OR REPLACE INTO benchmark_runs (run_id, benchmark_id, status, target_agents_json, started_at, finished_at, score, passed, failed, metadata_json, created_at, updated_at, label) ` +
      `VALUES ('${run.id}', '${SUITE}', 'complete', json_array('${run.target}'), '${at}', '${at}', 1, 1, 0, json_object('samples', 1), '${at}', '${at}', NULL);`,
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
    // ── 1. Open the Analytics tab, then its Benchmarks half.
    await page.locator('[data-action="center-tab"][data-tab="analytics"]').click();
    await page.waitForTimeout(2200);
    await page.locator('[data-action="analytics-tab"][data-tab="benchmarks"]').click();
    await page.waitForTimeout(2500);

    // ── 2. The all-runs explorer lists every run.
    const rows = page.locator(".explorer-row");
    check("the all-runs explorer has rows", (await rows.count()) >= 2, `rows=${await rows.count()}`);

    const nameOf = async (runId) => {
      const row = page.locator(`.explorer-row[data-run="${runId}"]`);
      if ((await row.count()) === 0) return "";
      return (await row.first().locator(".explorer-label").innerText()).replace(/\s+/g, " ").trim();
    };

    for (const run of RUNS) {
      const name = await nameOf(run.id);
      log(`run ${run.id} is named:`, name || "(missing)");
      check(`the run ${run.id} is named by the model it measured`, name === run.model, name);
      check(`the run ${run.id} does not wear the suite id`, name !== SUITE, name);
    }

    // ── 3. The suite still names the suite in its own column — by the
    // Suite's NAME since the payload carries it.
    const firstRow = page.locator(`.explorer-row[data-run="${RUNS[0].id}"]`).first();
    const cells = await firstRow.locator("td").allInnerTexts();
    log("row cells:", cells.map((c) => c.replace(/\s+/g, " ").trim()).join(" | "));
    check("the suite keeps its own column, named by the suite's NAME", cells[1]?.trim() === definition.name, cells[1] || "(no cell)");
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
