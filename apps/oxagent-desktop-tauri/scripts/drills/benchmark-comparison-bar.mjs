#!/usr/bin/env node
// Drill: the comparison bar names the runs it holds. The
// bar said HOW MANY runs are selected; the run cards carry no "selected"
// mark of their own, so the operator could not see WHAT they picked — the
// comparison's columns name the runs, but the bar (the thing that holds the
// picks) did not.
//
// The contract this drill pins: the bar names the runs it holds, by the
// shared run identity (the operator's label, else the model).
//
// Usage:
//   npm run drill:benchmark-comparison-bar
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
const log = (...a) => console.log("[benchmark-comparison-bar]", ...a);

const SUITE = "bench-ux-comparebar-probe";
const TASK = `${SUITE}:compare-task`;
const RUNS = [
  { id: "comparebar-run-a", label: "baseline", model: "probe-model-alpha", target: "alpha", minutes: 90 },
  { id: "comparebar-run-b", label: "after-fix", model: "probe-model-beta", target: "beta", minutes: 30 },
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
  name: "Compare bar probe",
  description: "A suite two runs of, for the comparison bar.",
  version: 1,
  created_at: stamp(120),
  updated_at: stamp(120),
  tasks: [
    {
      task_id: TASK,
      benchmark_id: SUITE,
      name: "compare task",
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

const seedRun = (run) => {
  const at = stamp(run.minutes);
  sql(
    `INSERT OR REPLACE INTO benchmark_runs (run_id, benchmark_id, status, target_agents_json, started_at, finished_at, score, passed, failed, metadata_json, created_at, updated_at, label) ` +
      `VALUES ('${run.id}', '${SUITE}', 'complete', json_array('${run.target}'), '${at}', '${at}', 1, 1, 0, json_object('samples', 1), '${at}', '${at}', '${run.label}');`,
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
    await page.waitForTimeout(2200);

    // ── 1. Put both runs in the comparison, the way the operator does.
    for (const run of RUNS) {
      const card = page.locator(`[data-context="benchmark-run"][data-run="${run.id}"]`);
      check(`the run card for ${run.label} is on the Benchmarks tab`, (await card.count()) > 0);
      await card.first().click({ button: "right" });
      await page.waitForTimeout(500);
      await page.locator('#threadContextMenu button[data-action="add-to-comparison"]').first().click();
      await page.waitForTimeout(800);
    }

    // ── 2. The bar names what it holds.
    const bar = page.locator(".comparison-bar");
    check("the comparison bar is up", (await bar.count()) > 0);
    const text = (await bar.first().innerText()).replace(/\s+/g, " ").trim();
    log("bar:", text);
    check("the bar says how many runs are selected", text.includes("2 runs selected for comparison"), text);
    check("the bar names the first run", text.includes(RUNS[0].label), text);
    check("the bar names the second run", text.includes(RUNS[1].label), text);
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
