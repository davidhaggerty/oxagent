#!/usr/bin/env node
// Drill: an unscored run wears a dash, not a false 0% .
// The analytics all-runs explorer rendered every not-yet-scored run —
// queued/running, or human-review cells still awaiting verdicts — with a
// "0%" score and a "0/0" passed count: numbers that say "it ran and passed
// nothing" about a run that has not run. This drill launches a real run,
// reads its explorer row WHILE it runs (dash expected), waits for the
// terminal score (numeric expected), then proves a genuinely-failing
// completed run keeps its numeric 0% + 0/N — the dash is for NOT-YET-SCORED,
// never for real failure.
//
// Usage:
//   npm run drill:benchmark-explorer-unscored [-- --engine=webkit]
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL
// (the drill seeds and deletes its own throwaway suites).

import { launchApp, probeGateway, GATEWAY, TOKEN } from "./lib.mjs";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const log = (...a) => console.log("[explorer-unscored]", ...a);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const SUITE_PASS = "bench-ux-unscored-pass";
const SUITE_FAIL = "bench-ux-unscored-fail";
const stamp = (minutesAgo) => new Date(Date.now() - minutesAgo * 60 * 1000).toISOString();

const api = (path, options = {}) =>
  fetch(`${GATEWAY}${path}`, {
    ...options,
    headers: { "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}`, ...(options.headers || {}) },
  });

const suiteDefinition = (id, name, expected) => ({
  benchmark_id: id,
  name,
  description: "A suite the explorer's unscored-row contract can be read against.",
  version: 1,
  created_at: stamp(120),
  updated_at: stamp(120),
  tasks: [
    {
      task_id: `${id}:task`,
      benchmark_id: id,
      name: "row task",
      ordinal: 1,
      prompt: "Say READY.",
      fixture_kind: "workspace",
      fixture_ref: "fixtures/python-coding-project",
      allowed_tools: ["read"],
      allowed_skills: [],
      verification_commands: [],
      scoring_rules: { expected_contains: expected },
      max_iterations: 1,
      timeout_seconds: 60,
      protected_paths: [],
      command_policy: [],
      network_policy: { enabled: false },
      created_at: stamp(120),
      updated_at: stamp(120),
    },
  ],
});

const dropSuite = async (id) => {
  await api(`/api/v1/benchmarks/${id}`, { method: "DELETE" }).catch(() => null);
};

const seedSuite = async (definition) => {
  const created = await api("/api/v1/benchmarks", { method: "POST", body: JSON.stringify({ benchmark: definition }) });
  if (!created.ok) throw new Error(`seeding ${definition.benchmark_id} failed: HTTP ${created.status}`);
};

const launchRun = async (suiteId) => {
  const launched = await (await api(`/api/v1/benchmarks/${suiteId}/runs`, {
    method: "POST",
    body: JSON.stringify({ agents: ["local"], temperature: 1, samples: 1 }),
  })).json();
  const runId = launched?.run?.run_id;
  if (!runId) throw new Error(`launch failed for ${suiteId}: ${JSON.stringify(launched).slice(0, 200)}`);
  return runId;
};

const runStatus = async (runId) =>
  (await (await api("/api/v1/benchmark-runs")).json()).runs?.find((r) => r.run_id === runId)?.status ?? "?";

const waitForTerminal = async (runId) => {
  for (let i = 0; i < 60; i++) {
    const status = await runStatus(runId);
    if (["complete", "partial", "failed", "cancelled"].includes(status)) return status;
    await sleep(2000);
  }
  return "still-running";
};

// The explorer row for a run, as the app renders it right now.
const rowCells = async (page, runId) => {
  await page.locator('[data-action="center-tab"][data-tab="analytics"]').click();
  await page.waitForTimeout(1200);
  const benchTab = page.locator('[data-action="analytics-tab"][data-tab="benchmarks"]');
  if (await benchTab.count()) {
    await benchTab.click();
    await page.waitForTimeout(1800);
  }
  return page.evaluate((rid) => {
    const row = document.querySelector(`.explorer-row[data-run="${rid}"]`);
    if (!row) return null;
    const cells = row.querySelectorAll("td");
    return { score: cells[3]?.textContent?.trim(), passed: cells[4]?.textContent?.trim() };
  }, runId);
};

const main = async () => {
  await probeGateway();
  for (const id of [SUITE_PASS, SUITE_FAIL]) await dropSuite(id);
  await seedSuite(suiteDefinition(SUITE_PASS, "Unscored pass probe", "READY"));
  await seedSuite(suiteDefinition(SUITE_FAIL, "Unscored fail probe", "UNMATCHABLE-NOT-A-WORD"));

  const { browser, page } = await launchApp();
  try {
    // ── 1. A run that is IN FLIGHT wears dashes, not 0% / 0-of-0.
    const liveRun = await launchRun(SUITE_PASS);
    log(`launched ${liveRun}`);
    let liveCells = null;
    for (let i = 0; i < 20; i++) {
      liveCells = await rowCells(page, liveRun);
      if (liveCells) break;
      await sleep(1000);
    }
    check("the in-flight run's row is in the explorer", Boolean(liveCells), JSON.stringify(liveCells));
    check("the in-flight run's Score cell is a dash, not 0%", liveCells?.score === "—", `score="${liveCells?.score}"`);
    check("the in-flight run's Passed cell is a dash, not 0/0", liveCells?.passed === "—", `passed="${liveCells?.passed}"`);

    // ── 2. Terminal: the row carries the real numbers.
    const status = await waitForTerminal(liveRun);
    check("the run reached a terminal status", ["complete", "partial"].includes(status), `status=${status}`);
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForTimeout(1800);
    const doneCells = await rowCells(page, liveRun);
    check("the completed run's Score cell is numeric", /^\d+%$/.test(doneCells?.score ?? ""), `score="${doneCells?.score}"`);
    check("the completed run's Passed cell is numeric N/N", /^\d+\/\d+$/.test(doneCells?.passed ?? ""), `passed="${doneCells?.passed}"`);

    // ── 3. A genuinely-failing completed run keeps its numeric zero.
    const failRun = await launchRun(SUITE_FAIL);
    const failStatus = await waitForTerminal(failRun);
    check("the failing run reached a terminal status", ["complete", "partial", "failed"].includes(failStatus), `status=${failStatus}`);
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForTimeout(1800);
    const failCells = await rowCells(page, failRun);
    check("a genuine 0% stays numeric (the dash is only for unscored)", failCells?.score === "0%", `score="${failCells?.score}"`);
    check("a genuine 0/N stays numeric", /^0\/\d+$/.test(failCells?.passed ?? ""), `passed="${failCells?.passed}"`);
  } finally {
    for (const id of [SUITE_PASS, SUITE_FAIL]) await dropSuite(id);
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
  console.error("benchmark-explorer-unscored drill failed:", err.message);
  process.exit(1);
});
