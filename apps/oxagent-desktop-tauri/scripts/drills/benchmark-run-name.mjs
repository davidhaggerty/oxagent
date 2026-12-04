#!/usr/bin/env node
// Drill: the run wizard names the run it starts. Every
// surface that shows a run names it by the operator's own word for it (the
// shared run identity) — but the wizard, the surface that STARTS the run, never
// asked for that word: the operator launched a run, found it on screen named
// by its suite, and had to go rename it in the lab panel afterwards.
//
// The contract this drill pins: the wizard asks for the run's name, and the
// run it starts carries that name.
//
// Usage:
//   npm run drill:benchmark-run-name
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXAGENT_DB_PATH (the gateway's sqlite DB — the drill seeds the suite
//      the wizard is opened for).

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
const log = (...a) => console.log("[benchmark-run-name]", ...a);

const SUITE = "bench-ux-wizard-probe";
const TASK = `${SUITE}:wizard-task`;
const RUN_NAME = "baseline arm";
const stamp = (minutesAgo) => new Date(Date.now() - minutesAgo * 60 * 1000).toISOString();

const api = (path, options = {}) =>
  fetch(`${GATEWAY}${path}`, {
    ...options,
    headers: { "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}`, ...(options.headers || {}) },
  });

// The gateway's create route rejects a task without `fixture_kind` (422), and a
// suite that was never created leaves the app with no definition to open the
// wizard for.
const definition = {
  benchmark_id: SUITE,
  name: "Wizard probe",
  description: "A suite the wizard can be opened for.",
  version: 1,
  created_at: stamp(120),
  updated_at: stamp(120),
  tasks: [
    {
      task_id: TASK,
      benchmark_id: SUITE,
      name: "wizard task",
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

const dropSuite = async () => {
  await api(`/api/v1/benchmarks/${SUITE}`, { method: "DELETE" }).catch(() => null);
};

const main = async () => {
  await probeGateway();
  await dropSuite();
  await api("/api/v1/benchmarks", { method: "POST", body: JSON.stringify({ benchmark: definition }) });

  const { browser, page } = await launchApp();
  try {
    await page.locator('[data-action="center-tab"][data-tab="benchmarks"]').click();
    await page.waitForTimeout(2200);

    // ── 1. Open the wizard for the suite.
    const card = page.locator(`[data-context="benchmark-definition"][data-benchmark="${SUITE}"]`);
    check("the suite's card is on the Benchmarks tab", (await card.count()) > 0);
    await card.locator('[data-action="run-benchmark"]').first().click();
    await page.waitForTimeout(1800);

    // ── 2. The wizard asks for the run's name.
    const nameInput = page.locator('[data-input="wizard-run-name"]');
    check("the wizard asks for the run's name", (await nameInput.count()) > 0);
    if ((await nameInput.count()) === 0) {
      // Without the field the wizard cannot name the run at all — the rest of
      // the drill is unreachable, and the baseline's failure is recorded.
      throw new Error("the wizard has no run-name field");
    }
    await nameInput.first().fill(RUN_NAME);
    await page.waitForTimeout(200);

    // ── 3. Launch it with a model selected.
    const model = page.locator('[data-action="wizard-toggle-agent"]').first();
    check("the wizard offers a model to run", (await model.count()) > 0);
    await model.click();
    await page.waitForTimeout(600);
    const launch = page.locator('[data-action="wizard-launch"]');
    check("the launch button is armed once a model is picked", !(await launch.first().isDisabled()));
    await launch.first().click();

    // ── 4. The run the wizard started carries the name.
    await page.waitForTimeout(3500);
    const state = await page.evaluate(() => ({
      modalOpen: Boolean(document.querySelector("#modal .modal-card, #modal form")),
      panel: (document.querySelector(".benchmark-panel")?.textContent || "").replace(/\s+/g, " ").trim().slice(0, 300),
    }));
    log("after launch:", JSON.stringify(state));
    const runs = await api("/api/v1/benchmark-results?limit=50")
      .then((result) => (result.runs || []).filter((run) => run.benchmark_id === SUITE).map((run) => ({ id: run.run_id, label: run.label, status: run.status })))
      .catch((error) => [{ error: String(error) }]);
    log("api runs:", JSON.stringify(runs));
    const cardTitles = await page.locator(".benchmark-run-card .run-title strong").allInnerTexts();
    log("run cards:", JSON.stringify(cardTitles));
    check(
      "the run it started carries the name the operator gave it",
      cardTitles.some((title) => title.trim() === RUN_NAME),
      `titles=${JSON.stringify(cardTitles)}`,
    );
  } finally {
    await dropSuite();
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
