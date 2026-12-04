#!/usr/bin/env node
// Drill: "Save as New" creates a NEW suite. The editor's
// "Save as New" promised a copy. With the Benchmark ID unchanged, the save
// landed on the SAME id and upserted the suite being edited — the operator's
// original (and the run history that points at its version) replaced by the
// edit, under a button that said it would keep both.
//
// The contract this drill pins: "Save as New" leaves the suite being edited
// intact and lands a copy beside it.
//
// Usage:
//   npm run drill:benchmark-save-as-new
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL.

import { launchApp, probeGateway, GATEWAY, TOKEN } from "./lib.mjs";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const log = (...a) => console.log("[benchmark-save-as-new]", ...a);

const SUITE = "bench-ux-saveasnew-probe";
const TASK = `${SUITE}:save-task`;
const ORIGINAL_NAME = "Original suite name";
const ORIGINAL_PROMPT = "Say READY.";
const EDITED_PROMPT = "Say READY, twice.";
const stamp = (minutesAgo) => new Date(Date.now() - minutesAgo * 60 * 1000).toISOString();

const api = (path, options = {}) =>
  fetch(`${GATEWAY}${path}`, {
    ...options,
    headers: { "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}`, ...(options.headers || {}) },
  });

const definition = {
  benchmark_id: SUITE,
  name: ORIGINAL_NAME,
  description: "A suite the editor's Save as New is exercised on.",
  version: 1,
  created_at: stamp(120),
  updated_at: stamp(120),
  tasks: [
    {
      task_id: TASK,
      benchmark_id: SUITE,
      name: "save task",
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

const suiteNames = async () => {
  const response = await api("/api/v1/benchmark-results?limit=50")
    .then((result) => result.json())
    .catch((error) => ({ error: String(error) }));
  const results = response || {};
  log("api keys:", Object.keys(results).join(","), "ids:", (results.benchmarks || []).map((suite) => suite.benchmark_id).join(","));
  return (results.benchmarks || [])
    .filter((suite) => suite.benchmark_id === SUITE || suite.benchmark_id.startsWith(`${SUITE}-`))
    .map((suite) => ({
      id: suite.benchmark_id,
      name: suite.name,
      prompt: (suite.tasks || []).map((task) => task.prompt).join(" | "),
    }));
};

const dropSuites = async () => {
  const suites = await suiteNames();
  for (const suite of suites) {
    await api(`/api/v1/benchmarks/${suite.id}`, { method: "DELETE" }).catch(() => null);
  }
};

const main = async () => {
  await probeGateway();
  await dropSuites();
  await api("/api/v1/benchmarks", { method: "POST", body: JSON.stringify({ benchmark: definition }) });

  const { browser, page } = await launchApp();
  try {
    await page.locator('[data-action="center-tab"][data-tab="benchmarks"]').click();
    await page.waitForTimeout(2200);

    // ── 1. Open the suite's editor.
    const card = page.locator(`[data-context="benchmark-definition"][data-benchmark="${SUITE}"]`);
    check("the suite's card is on the Benchmarks tab", (await card.count()) > 0);
    await card.locator('[data-action="toggle-card-menu"]').first().click();
    await page.waitForTimeout(600);
    await page.locator('[data-action="edit-benchmark"]').first().click();
    await page.waitForTimeout(1600);

    // ── 2. Edit the TASK (not the name: typing a name rewrites the id, and
    // an edited id already lands as a new suite). The id stays as it is —
    // the case where "Save as New" promised a copy.
    const prompt = page.locator('[name="task-prompt"]');
    check("the editor opened on the suite's task", (await prompt.count()) > 0);
    await prompt.first().fill(EDITED_PROMPT);
    const idValue = await page.locator('[data-input="benchmark-id"]').first().inputValue();
    check("the suite's id is unchanged by the edit", idValue === SUITE, `id=${idValue}`);
    const saveAsNew = page.locator('button[name="submit_action"][value="save-as-new"]');
    check("the editor offers Save as New", (await saveAsNew.count()) > 0);
    await saveAsNew.first().click();
    await page.waitForTimeout(2500);

    // ── 3. The original survives; the copy lands beside it.
    const suites = await suiteNames();
    log("suites:", JSON.stringify(suites));
    const original = suites.find((suite) => suite.id === SUITE);
    const copy = suites.find((suite) => suite.id !== SUITE);
    check("the suite being edited survives the copy", Boolean(original) && original.prompt === ORIGINAL_PROMPT, JSON.stringify(suites));
    check("the copy lands beside it, under a new id", Boolean(copy), JSON.stringify(suites));
    check("the copy carries the edit", Boolean(copy) && copy.prompt === EDITED_PROMPT, JSON.stringify(suites));
  } finally {
    await dropSuites();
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
