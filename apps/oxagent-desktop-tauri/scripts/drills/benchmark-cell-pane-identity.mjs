#!/usr/bin/env node
// Drill: a watched cell names the RUN it belongs to. The
// cell pane — the live view of one benchmark cell — titles itself with the
// cell (the task and the model) and its second line repeated the MODEL, so
// the pane said the model twice and the run not at all: an operator watching
// a cell of "baseline" and a cell of "after-fix" could not tell which run
// they were reading.
//
// The contract this drill pins: the pane's second line names the run (the
// operator's own label for it, else its suite), and never repeats the model
// the title already carries.
//
// Usage:
//   npm run drill:benchmark-cell-pane-identity
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXAGENT_DB_PATH (the gateway's sqlite DB — the drill seeds a suite and
//      two runs so the rail has cells to open).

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
const log = (...a) => console.log("[benchmark-cell-pane-identity]", ...a);

const SUITE = "bench-ux-pane-probe";
const TASK = `${SUITE}:pane-task`;
const MODEL = "probe-model-zeta";
const LABELLED = "after-fix";
const RUNS = [
  { id: "pane-probe-run-a", label: null, minutes: 90 },
  { id: "pane-probe-run-b", label: LABELLED, minutes: 30 },
];
const stamp = (minutesAgo) => new Date(Date.now() - minutesAgo * 60 * 1000).toISOString();

const sql = (statement) => execSync(`sqlite3 "${DB_PATH}" "${statement}"`, { encoding: "utf8" });

const api = (path, options = {}) =>
  fetch(`${GATEWAY}${path}`, {
    ...options,
    headers: { "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}`, ...(options.headers || {}) },
  });

// The gateway's create route rejects a task without `fixture_kind` (422), and
// a suite that was never created leaves the app with no definition — the rail
// cannot derive a cell's session, and no cell row appears.
const definition = {
  benchmark_id: SUITE,
  name: "Pane probe",
  description: "A suite with one task and two runs.",
  version: 1,
  created_at: stamp(120),
  updated_at: stamp(120),
  tasks: [
    {
      task_id: TASK,
      benchmark_id: SUITE,
      name: "pane task",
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
      `VALUES ('${run.id}', '${SUITE}', 'complete', json_array('local'), '${at}', '${at}', 1, 1, 0, json_object('samples', 1), '${at}', '${at}', ${run.label ? `'${run.label}'` : "NULL"});`,
  );
  sql(
    `INSERT OR REPLACE INTO benchmark_task_runs (task_run_id, run_id, task_id, target_agent, selected_agent, model, status, score, passed, duration_ms, prompt_tokens, completion_tokens, total_tokens, created_at, updated_at) ` +
      `VALUES ('${run.id}-cell', '${run.id}', '${TASK}', 'local', 'local', '${MODEL}', 'passed', 1, 1, 1200, 10, 20, 30, '${at}', '${at}');`,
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

    // ── 1. The rail's cells open the pane.
    const cells = page.locator(".bench-rail-cell");
    check("the rail lists the runs' cells", (await cells.count()) >= 2, `cells=${await cells.count()}`);

    // The LABELLED run's cell — the operator's own name for the run is what
    // the pane must carry.
    const labelledGroup = page.locator(".bench-rail-run", { has: page.locator(".bench-rail-run-head strong", { hasText: LABELLED }) });
    check("the labelled run is in the rail", (await labelledGroup.count()) > 0);
    await labelledGroup.first().locator(".bench-rail-cell").first().click();
    await page.waitForTimeout(1600);

    // ── 2. The pane names the run.
    const header = await page.evaluate(() => ({
      title: document.querySelector(".chat-title")?.textContent?.trim() || "",
      meta: document.querySelector(".chat-header .meta")?.textContent?.trim() || "",
    }));
    log("pane header:", JSON.stringify(header));
    check("the pane's title names the cell", header.title.includes("pane task") && header.title.includes(MODEL), header.title);
    check("the pane's second line names the run", header.meta === LABELLED, `meta=${header.meta}`);
    check("the pane's second line does not repeat the model", !header.meta.includes(MODEL), `meta=${header.meta}`);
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
