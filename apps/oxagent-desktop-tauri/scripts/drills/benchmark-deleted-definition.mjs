#!/usr/bin/env node
// Drill: a run describes itself after its definition is deleted (bench-ux
//). The scorecard's task-definition facts resolve through the live
// catalog — so a run whose definition row is gone used to lose the prompt +
// scoring it was graded against. The run carries metadata.definition_snapshot
// (definitions are immutable once runs exist, so the snapshot IS the run-time
// truth); the resolver now falls back to it. This drill seeds a suite + a
// completed receipt-less run, deletes the DEFINITION ROW directly (bypassing
// the API cascade — whatever path produced an orphan run, this is its shape),
// and asserts the scorecard still renders the task definition from the
// snapshot.
//
// Usage:
//   npm run drill:benchmark-deleted-definition
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXAGENT_DB_PATH (the gateway's sqlite DB — the drill seeds the suite
//      and the orphan run in it).

import { execSync } from "node:child_process";
import { launchApp, probeGateway, GATEWAY, TOKEN } from "./lib.mjs";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const log = (...a) => console.log("[deleted-definition]", ...a);

const SUITE = "bench-ux-orphan-suite";
const TASK = `${SUITE}:pagoda`;
const stamp = (minutesAgo) => new Date(Date.now() - minutesAgo * 60 * 1000).toISOString();

const sql = (statement) => execSync(`sqlite3 "${process.env.OXAGENT_DB_PATH}" "${statement}"`, { encoding: "utf8" });

const api = (path, options = {}) =>
  fetch(`${GATEWAY}${path}`, {
    ...options,
    headers: { "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}`, ...(options.headers || {}) },
  });

const definition = {
  benchmark_id: SUITE,
  name: "Orphan probe",
  description: "A suite the deleted-definition contract reads against.",
  version: 1,
  created_at: stamp(120),
  updated_at: stamp(120),
  tasks: [
    {
      task_id: TASK,
      benchmark_id: SUITE,
      name: "pagoda",
      ordinal: 1,
      prompt: "Build the pagoda.",
      fixture_kind: "inline",
      allowed_tools: [],
      allowed_skills: [],
      verification_commands: [],
      scoring_rules: { expected_contains: "pagoda" },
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

const dropAll = () => {
  try { sql(`DELETE FROM benchmark_task_runs WHERE run_id='orphan-run-1';`); } catch {}
  try { sql(`DELETE FROM benchmark_runs WHERE run_id='orphan-run-1';`); } catch {}
  try { sql(`DELETE FROM benchmarks WHERE benchmark_id='${SUITE}';`); } catch {}
  api(`/api/v1/benchmarks/${SUITE}`, { method: "DELETE" }).catch(() => null);
};

const main = async () => {
  await probeGateway();
  await dropAll();
  const created = await api("/api/v1/benchmarks", { method: "POST", body: JSON.stringify({ benchmark: definition }) });
  if (!created.ok) throw new Error(`seeding failed: HTTP ${created.status}`);

  // A completed, receipt-less cell of that suite, seeded directly so no
  // provider round-trip is needed. The metadata carries the definition
  // snapshot — the run describes itself. Python's sqlite3 does the insert:
  // JSON quoting through the shell would mangle the snapshot.
  execSync(
    `python3 - ${JSON.stringify(JSON.stringify(definition))} <<'PYEOF'\nimport json, sqlite3, sys\nsnapshot = json.loads(sys.argv[1])\nat = snapshot["updated_at"]\nconn = sqlite3.connect(${JSON.stringify(process.env.OXAGENT_DB_PATH)})\nconn.execute("INSERT OR REPLACE INTO benchmark_runs (run_id, benchmark_id, status, target_agents_json, started_at, finished_at, score, passed, failed, metadata_json, created_at, updated_at, label) VALUES (?, ?, 'complete', json_array('auto'), ?, ?, 0, 0, 1, json_object('definition_snapshot', json(?)), ?, ?, NULL)", ("orphan-run-1", "${SUITE}", at, at, json.dumps(snapshot), at, at))\nconn.execute("INSERT OR REPLACE INTO benchmark_task_runs (task_run_id, run_id, task_id, target_agent, selected_agent, model, status, score, passed, duration_ms, prompt_tokens, completion_tokens, total_tokens, created_at, updated_at) VALUES (?, 'orphan-run-1', ?, 'auto', 'auto', 'probe-model', 'failed', 0, 0, 900, 10, 5, 15, ?, ?)", ("orphan-run-1:cell", "${TASK}", at, at))\nconn.commit()\nPYEOF`,
    { encoding: "utf8", env: process.env },
  );

  // The definition row goes away — the run (and its snapshot) stay.
  sql(`DELETE FROM benchmarks WHERE benchmark_id='${SUITE}';`);
  const orphans = sql(`SELECT count(*) FROM benchmark_runs WHERE benchmark_id='${SUITE}';`).trim();
  check("the orphan run survives its definition's deletion", orphans === "1", `rows=${orphans}`);

  const { browser, page } = await launchApp();
  try {
    await page.locator('[data-action="center-tab"][data-tab="analytics"]').click();
    await page.waitForTimeout(2200);
    await page.locator('[data-action="analytics-tab"][data-tab="benchmarks"]').click();
    await page.waitForTimeout(2200);

    // ── 1. The explorer row exists and (bonus) names nothing but
    //       the raw id — the suite is gone.
    const row = page.locator('.explorer-row[data-run="orphan-run-1"]');
    check("the orphan run is in the explorer", (await row.count()) > 0);
    await row.first().click();
    await page.waitForTimeout(2200);

    // ── 2. The scorecard opens; the task row is expandable on the snapshot.
    const expandable = page.locator(".task-result.is-expandable").first();
    check("the task row is expandable (the snapshot supplies the definition)", (await expandable.count()) > 0);
    await page.locator('[data-action="toggle-task-expand"]').first().click();
    await page.waitForTimeout(600);

    // ── 3. The expanded panel shows the task definition FROM THE SNAPSHOT.
    const panel = page.locator(".task-output").first();
    const text = (await panel.count()) ? await panel.first().innerText() : "";
    check("the expanded panel carries the task definition", /task definition/i.test(text), text.slice(0, 120));
    check("the definition's prompt renders from the snapshot", text.includes("Build the pagoda."), text.slice(0, 160));
    check("the scoring expectation renders from the snapshot", text.includes("pagoda"), text.slice(0, 160));
  } finally {
    await dropAll();
    await browser.close().catch(() => {});
  }

  const failed = results.filter((r) => !r.ok);
  if (failed.length) {
    console.error(`\n${failed.length} check(s) failed`);
    process.exit(1);
  }
  log("LIVE VALIDATION PASSED");
};

main().catch((err) => {
  console.error("benchmark-deleted-definition drill failed:", err.message);
  process.exit(1);
});
