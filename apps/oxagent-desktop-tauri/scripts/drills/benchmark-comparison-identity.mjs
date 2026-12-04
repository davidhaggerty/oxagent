#!/usr/bin/env node
// Drill: the comparison's columns must name what they compare (bench-ux
//). The comparison view IS the operator's "which model won?"
// screen — but every column head named the SUITE, so two runs of one suite
// (the operator's own comparison) carried interchangeable headers: the same
// id, the same suite, and only a timestamp apart. The run card next to it
// names the model; the comparison did not.
//
// The contract this drill pins: each column names the RUN — the operator's
// own label when set, otherwise the model the run measured — and the cell's
// accessible name says the same thing, so the columns can be told apart.
//
// Usage:
//   npm run drill:benchmark-comparison-identity
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXAGENT_DB_PATH (the gateway's sqlite DB — the drill seeds two runs
//      of one suite, each measured against a different model).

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
const log = (...a) => console.log("[benchmark-comparison-identity]", ...a);

const SUITE = "bench-ux-identity-probe";
const RUN_A = "bench-ux-identity-run-a";
const RUN_B = "bench-ux-identity-run-b";
const MODEL_A = "probe-model-alpha";
const MODEL_B = "probe-model-beta";
const NOW = new Date().toISOString();

const sql = (statement) => execSync(`sqlite3 "${DB_PATH}" "${statement}"`, { encoding: "utf8" });

const api = (path, options = {}) =>
  fetch(`${GATEWAY}${path}`, {
    ...options,
    headers: { "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}`, ...(options.headers || {}) },
  });

const task = (id, name, prompt) => ({
  task_id: `${SUITE}:${id}`,
  benchmark_id: SUITE,
  name,
  ordinal: id === "one" ? 1 : 2,
  prompt,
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
  created_at: NOW,
  updated_at: NOW,
});

const definition = {
  benchmark_id: SUITE,
  name: "Identity probe",
  description: "Two runs of one suite, measured against two models.",
  version: 1,
  created_at: NOW,
  updated_at: NOW,
  tasks: [task("one", "first task", "Say hello."), task("two", "second task", "Say hello again.")],
};

// Two runs of the SAME suite, each measured against its own model: run A
// passes the first task, run B passes the second. The comparison's columns
// must be told apart by the model they measured. The two runs carry
// different start stamps — the table's natural key is
// (benchmark_id, started_at, target_agents_json), so identical stamps would
// make them one row.
const seedRuns = () => {
  const run = (id, model, passedTask, failedTask, offsetSeconds) => {
    const stamp = new Date(Date.now() + offsetSeconds * 1000).toISOString();
    sql(
      `INSERT OR REPLACE INTO benchmark_runs (run_id, benchmark_id, status, target_agents_json, started_at, finished_at, score, passed, failed, metadata_json, created_at, updated_at) ` +
        `VALUES ('${id}', '${SUITE}', 'complete', json_array('local'), '${stamp}', '${stamp}', 0.5, 1, 1, json_object('samples', 1), '${stamp}', '${stamp}');`,
    );
    for (const [suffix, taskName, ok] of [["one", "first task", passedTask], ["two", "second task", failedTask]]) {
      sql(
        `INSERT OR REPLACE INTO benchmark_task_runs (task_run_id, run_id, task_id, target_agent, selected_agent, model, status, score, passed, duration_ms, failure_reason, failure_category, prompt_tokens, completion_tokens, total_tokens, created_at, updated_at) ` +
          `VALUES ('${id}-${suffix}', '${id}', '${SUITE}:${suffix}', 'local', 'local', '${model}', '${ok ? "passed" : "failed"}', ${ok ? 1 : 0}, ${ok ? 1 : 0}, 1200, ` +
          `${ok ? "null" : "'The answer did not include the expected text.'"}, ${ok ? "null" : "'mismatch'"}, 10, 20, 30, '${stamp}', '${stamp}');`,
      );
    }
  };
  run(RUN_A, MODEL_A, true, false, 0);
  run(RUN_B, MODEL_B, false, true, -60);
};

const dropRuns = () => {
  try {
    sql(`DELETE FROM benchmark_task_runs WHERE run_id IN ('${RUN_A}', '${RUN_B}');`);
    sql(`DELETE FROM benchmark_runs WHERE run_id IN ('${RUN_A}', '${RUN_B}');`);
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
  dropRuns();
  await api("/api/v1/benchmarks", { method: "POST", body: JSON.stringify({ benchmark: definition }) });
  seedRuns();

  const { browser, page } = await launchApp();
  try {
    // ── 1. Both runs are on the Benchmarks tab, and each names the model it
    // measured (the run card already does).
    await page.locator('[data-action="center-tab"][data-tab="benchmarks"]').click();
    await page.waitForTimeout(1800);
    const cards = await page.locator('[data-context="benchmark-run"]').count();
    check("both seeded runs are on the Benchmarks tab", cards >= 2, `cards=${cards}`);
    const cardText = await page.locator('[data-context="benchmark-run"]').first().innerText().catch(() => "");
    check("the run card names the model it measured", cardText.includes(MODEL_A) || cardText.includes(MODEL_B), cardText.slice(0, 160));

    // ── 2. Select both runs for comparison.
    for (const runId of [RUN_A, RUN_B]) {
      const card = page.locator(`[data-context="benchmark-run"][data-run="${runId}"]`);
      await card.locator('[data-action="toggle-card-menu"]').first().click();
      await page.waitForTimeout(250);
      await page.locator('[data-action="add-to-comparison"]').first().click();
      await page.waitForTimeout(250);
    }
    const bar = await page.locator(".comparison-bar").count();
    check("the comparison bar offers the comparison", bar > 0);
    await page.locator('[data-action="compare-runs"]').click();
    await page.waitForTimeout(900);

    // ── 3. THE CONTRACT: each column names the run it holds.
    const heads = await page.evaluate(() =>
      [...document.querySelectorAll(".comparison-table thead th")].map((th) => ({
        text: (th.textContent || "").replace(/\s+/g, " ").trim(),
        title: th.getAttribute("title") || "",
      })),
    );
    const headTexts = heads.map((h) => h.text);
    check("the comparison has a column per run", headTexts.length === 3, `heads=${headTexts.length} ${JSON.stringify(headTexts)}`);
    check(
      "a column names the model it measured",
      headTexts.some((t) => t.includes(MODEL_A)) && headTexts.some((t) => t.includes(MODEL_B)),
      JSON.stringify(headTexts),
    );
    // The columns' identities differ — not merely their timestamps.
    const identities = new Set(heads.slice(1).map((h) => h.title || h.text.split(" · ")[0]));
    check("the two run columns name different runs", identities.size === 2, JSON.stringify([...identities]));
    // The cell's accessible name says the same thing as its column.
    const cellLabel = await page.locator(".comparison-cell").first().getAttribute("aria-label").catch(() => "");
    check(
      "a cell's accessible name names its run",
      cellLabel.includes(MODEL_A) || cellLabel.includes(MODEL_B),
      cellLabel,
    );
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
