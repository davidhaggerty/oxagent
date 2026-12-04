#!/usr/bin/env node
// Drill: the Command Center's RECENTLY-ENDED tail names a finished benchmark
// Cell by what it ran.
//
// The Command Center is the cross-session surface: live cards on top, the
// "what just finished?" tail below. The tail's rows come from the run audit,
// and a benchmark cell's title fell back to its session's first message —
// the harness's instruction to the cell ("[Benchmark task 1/1: …]"). So every
// finished benchmark cell answered "what just finished?" with a truncated
// PROMPT, while the live card one panel above named the same cell by its
// task. The operator had no name for the work that just ended.
//
// The contract this drill pins: a finished benchmark row in the tail names the
// task it ran (the run's label for a run row), never the harness's prompt.
//
// Usage:
//   npm run drill:benchmark-command-center-tail
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXAGENT_DB_PATH (the gateway's sqlite DB — the drill seeds the audit
//      row the tail reads).

import { execSync } from "node:child_process";
import { launchApp, probeGateway, gateway, GATEWAY, TOKEN, DB_PATH } from "./lib.mjs";

if (!DB_PATH) throw new Error("OXAGENT_DB_PATH is required (the gateway's sqlite DB)");

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const log = (...a) => console.log("[benchmark-command-center-tail]", ...a);

const SUITE = "bench-ux-tail-probe";
const TASK_NAME = "tail naming task";
const RUN_ID = "bench-ux-tail-run";
const CELL_SESSION = `benchmark-task:${RUN_ID}:0:0`;
const HARNESS_PROMPT = `[Benchmark task 1/1: ${TASK_NAME}]\n\nDo the thing.`;
const NOW = new Date();
const STAMP = NOW.toISOString();
const FINISHED = new Date(NOW.getTime() - 60 * 1000).toISOString();

const sql = (statement) => execSync(`sqlite3 "${DB_PATH}" "${statement}"`, { encoding: "utf8" });
const q = (statement) => sql(statement).trim();

const definition = {
  benchmark_id: SUITE,
  name: "Tail probe",
  description: "A suite whose finished cell must be named in the Command Center's tail.",
  version: 1,
  created_at: STAMP,
  updated_at: STAMP,
  tasks: [
    {
      task_id: `${SUITE}:tail-task`,
      benchmark_id: SUITE,
      name: TASK_NAME,
      ordinal: 1,
      prompt: HARNESS_PROMPT,
      fixture_kind: "workspace",
      fixture_ref: "fixtures/python-coding-project",
      allowed_tools: ["read"],
      allowed_skills: [],
      verification_commands: [],
      scoring_rules: { expected_contains: "ok" },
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

const seed = () => {
  sql(
    `INSERT OR REPLACE INTO benchmark_runs (run_id, benchmark_id, status, target_agents_json, started_at, finished_at, score, passed, failed, metadata_json, created_at, updated_at, label) ` +
      `VALUES ('${RUN_ID}', '${SUITE}', 'complete', json_array('local'), '${STAMP}', '${FINISHED}', 1, 1, 0, json_object('samples', 1), '${STAMP}', '${STAMP}', 'tail probe run');`,
  );
  sql(
    `INSERT OR REPLACE INTO benchmark_task_runs (task_run_id, run_id, task_id, target_agent, selected_agent, model, status, score, passed, duration_ms, prompt_tokens, completion_tokens, total_tokens, created_at, updated_at) ` +
      `VALUES ('${RUN_ID}-task', '${RUN_ID}', '${SUITE}:tail-task', 'local', 'local', 'probe-model', 'passed', 1, 1, 1200, 10, 20, 30, '${STAMP}', '${STAMP}');`,
  );
  // The cell's pseudo-session, the harness's instruction as its first
  // message, and the audit row the tail reads. The prompt message is what
  // the tail used to name the cell.
  sql(
    `INSERT OR REPLACE INTO sessions (id, created_at, updated_at, title, channel, metadata_json) ` +
      `VALUES ('${CELL_SESSION}', '${STAMP}', '${STAMP}', NULL, 'benchmark-task', '{}');`,
  );
  sql(
    `INSERT INTO messages (session_id, role, content, timestamp) ` +
      `VALUES ('${CELL_SESSION}', 'user', '${HARNESS_PROMPT.replace(/\n/g, " ")}', '${STAMP}');`,
  );
  sql(
    `INSERT OR REPLACE INTO agent_runs (run_id, session_id, channel, model, status, started_at, finished_at, total_tokens, thread_id) ` +
      `VALUES ('${CELL_SESSION}', '${CELL_SESSION}', 'benchmark', 'probe-model', 'completed', '${STAMP}', '${FINISHED}', 30, '${CELL_SESSION}');`,
  );
};

const drop = () => {
  try {
    sql(`DELETE FROM agent_runs WHERE run_id='${CELL_SESSION}';`);
    sql(`DELETE FROM messages WHERE session_id='${CELL_SESSION}';`);
    sql(`DELETE FROM sessions WHERE id='${CELL_SESSION}';`);
    sql(`DELETE FROM benchmark_task_runs WHERE run_id='${RUN_ID}';`);
    sql(`DELETE FROM benchmark_runs WHERE run_id='${RUN_ID}';`);
  } catch {
    /* the rows may already be gone */
  }
};

const main = async () => {
  await probeGateway();
  await gateway(`/api/v1/benchmarks/${SUITE}`, { method: "DELETE" }).catch(() => null);
  drop();
  const created = await gateway("/api/v1/benchmarks", { method: "POST", body: JSON.stringify({ benchmark: definition }) });
  if (!created.ok) throw new Error(`seed definition: HTTP ${created.status} — ${await created.text()}`);
  seed();
  log("seeded run", RUN_ID, "cell", CELL_SESSION);

  const { browser, page } = await launchApp();
  try {
    // ── 1. Open the Command Center (the rail's "Command" entry).
    await page.locator('[data-action="command-window"]').first().click();
    await page.waitForSelector("#floatWindow-command", { timeout: 15000 });
    check("the Command Center window opens", true);

    // ── 2. The tail's Benchmarks filter, then the finished cell's row.
    let card = null;
    for (let i = 0; i < 12 && !card; i++) {
      await page.evaluate(() => {
        const chip = document.querySelector('[data-action="command-ended-filter"][data-filter="bench"]');
        chip?.click();
      });
      await page.waitForTimeout(700);
      await page.evaluate(() => document.querySelector('[data-action="command-refresh"]')?.click()).catch(() => {});
      await page.waitForTimeout(700);
      card = await page
        .locator(`#floatWindow-command .cc-ended-card[data-run="${CELL_SESSION}"]`)
        .first()
        .count()
        .then((n) => (n ? true : false));
    }
    check("the finished benchmark cell has a row in the tail", card === true);

    const title = card
      ? await page.locator(`#floatWindow-command .cc-ended-card[data-run="${CELL_SESSION}"] .cc-thread`).first().innerText().catch(() => "")
      : "";
    const titleAttr = card
      ? await page.locator(`#floatWindow-command .cc-ended-card[data-run="${CELL_SESSION}"] .cc-thread`).first().getAttribute("title").catch(() => "")
      : "";

    check(
      "the tail names the cell by the task it ran",
      title.trim() === TASK_NAME,
      JSON.stringify({ title: title.trim(), expected: TASK_NAME, titleAttr }),
    );
    check(
      "the tail does not name the cell by the harness's prompt",
      !title.includes("Benchmark task") && !title.includes("Do the thing"),
      JSON.stringify(title.trim()),
    );
  } finally {
    await gateway(`/api/v1/benchmarks/${SUITE}`, { method: "DELETE" }).catch(() => null);
    drop();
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
