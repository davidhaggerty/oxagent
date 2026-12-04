#!/usr/bin/env node
// Drill: keyboard-complete benchmark launch wizard (keyboard & a11y lens).
// The whole launch journey driven keyboard-only — no mouse anywhere: Tab to
// the Bench tab → Run → the wizard takes focus → Tab to the model card,
// Enter selects (Launch gating reacts) → Tab to samples, type → Tab to
// Launch, Enter launches (modal closes, queued run lands, run completes).
// Also asserts the Escape exit path. Guards the K column of the ui loop's
// workflow-coverage matrix (first row measured); the walk that preceded this
// drill found the journey already keyboard-complete — this locks it.
//
// Usage:
//   npm run drill:benchmark-wizard-keyboard
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXMARK_BENCH_ID (default oxmark-14 — must be seeded).

import { chromium } from "playwright-core";
import { probeGateway, GATEWAY, TOKEN, HARNESS } from "./lib.mjs";

const BENCH_ID = process.env.OXMARK_BENCH_ID || "oxmark-14";
const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const log = (...a) => console.log("[wizard-keyboard]", ...a);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const api = (path, options = {}) =>
  fetch(`${GATEWAY}${path}`, { ...options, headers: { "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}`, ...(options.headers || {}) } });

const main = async () => {
  await probeGateway();
  const defs = await (await api("/api/v1/benchmarks")).json();
  if (!(defs.benchmarks || []).some((b) => b.benchmark_id === BENCH_ID)) {
    throw new Error(`${BENCH_ID} not seeded — create it (oxagent benchmark create --template oxmark-14)`);
  }

  const browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  let runRow = null;
  await page.addInitScript((token) => {
    localStorage.setItem("oxagent.gatewayToken", token);
    localStorage.removeItem("oxagent.selectedSession");
  }, TOKEN);
  await page.goto(HARNESS, { waitUntil: "domcontentloaded" });
  await page.waitForTimeout(1800);
  const focus = () => page.evaluate(() => {
    const el = document.activeElement;
    return {
      tag: el?.tagName || "none",
      action: el?.dataset?.action || "",
      tab: el?.dataset?.tab || "",
      type: el?.type || "",
      label: (el?.innerText || el?.getAttribute("aria-label") || el?.name || "").trim().slice(0, 30),
    };
  });
  const tabTo = async (predicate, maxSteps, what) => {
    for (let i = 0; i < maxSteps; i++) {
      const f = await focus();
      if (predicate(f)) return f;
      await page.keyboard.press("Tab");
      await page.waitForTimeout(30);
    }
    return null;
  };

  try {
    // 1. Bench tab by Tab + Enter.
    const benchTab = await tabTo((f) => f.action === "center-tab" && f.tab === "benchmarks", 30, "bench tab");
    check("Bench tab reachable by Tab", Boolean(benchTab), `stuck at ${(await focus()).tag}/${(await focus()).action}`);
    await page.keyboard.press("Enter");
    await page.waitForTimeout(1000);

    // 2. Esc exit first: open the wizard, then close it with Escape (clean,
    //    nothing selected — no discard guard should fire).
    const runBtn = await tabTo((f) => f.action === "run-benchmark", 40, "run button");
    check("Run button reachable by Tab", Boolean(runBtn), `stuck at ${(await focus()).tag}/${(await focus()).action}`);
    await page.keyboard.press("Enter");
    await page.waitForSelector("#modal[open]", { timeout: 10000 });
    const inModal = await page.evaluate(() => !!document.activeElement?.closest?.("#modal"));
    check("wizard open: focus moves into the modal", inModal === true);
    await page.keyboard.press("Escape");
    await page.waitForTimeout(700);
    const escClosed = await page.evaluate(() => !document.querySelector("#modal[open]"));
    check("Escape exits a clean wizard (dialog closes)", escClosed === true);

    // 3. Reopen and drive the full launch keyboard-only.
    const runBtn2 = await tabTo((f) => f.action === "run-benchmark", 40, "run button");
    await page.keyboard.press("Enter");
    await page.waitForSelector("#modal[open]", { timeout: 10000 });

    const agentCard = await tabTo((f) => f.action === "wizard-toggle-agent", 40, "model card");
    check("model card reachable by Tab", Boolean(agentCard), `stuck at ${(await focus()).tag}/${(await focus()).action}`);
    const gateBefore = await page.evaluate(() => document.querySelector('[data-action="wizard-launch"]')?.disabled);
    await page.keyboard.press("Enter");
    await page.waitForTimeout(400);
    const gateAfter = await page.evaluate(() => ({
      disabled: document.querySelector('[data-action="wizard-launch"]')?.disabled,
      selected: document.querySelector('[data-action="wizard-toggle-agent"]')?.getAttribute("aria-pressed") === "true"
        || (document.querySelector('[data-action="wizard-toggle-agent"]')?.className || "").includes("selected"),
    }));
    check("Launch gated before keyboard model selection", gateBefore === true);
    check("Enter selects the model (keyboard parity with click)", gateAfter.disabled === false && gateAfter.selected === true,
      `disabled=${gateAfter.disabled} selected=${gateAfter.selected}`);

    // 4. The launch dials live folded under "more" (directive 4):
    //    open the disclosure by keyboard, then Tab to the samples field,
    //    type, then Launch by Tab + Enter.
    const more = await tabTo((f) => f.action === "wizard-more-toggle", 30, "more disclosure");
    check("the launch-settings disclosure is reachable by Tab", Boolean(more), `stuck at ${(await focus()).action}`);
    await page.keyboard.press("Enter");
    await page.waitForTimeout(250);
    const samples = await tabTo((f) => f.tag === "INPUT" && f.type === "number", 20, "samples input");
    check("samples input reachable by Tab inside the opened disclosure", Boolean(samples));
    await page.keyboard.type("1");
    const launchBtn = await tabTo((f) => f.action === "wizard-launch", 15, "launch button");
    check("Launch button reachable by Tab", Boolean(launchBtn));
    await page.keyboard.press("Enter");
    await page.waitForTimeout(2000);
    const launched = await page.evaluate(() => ({
      modalOpen: document.querySelector("#modal")?.hasAttribute("open"),
      queued: /queued|running/i.test(document.querySelector("#transcript")?.innerText?.slice(0, 400) || ""),
    }));
    check("Enter on Launch closes the wizard and queues the run", launched.modalOpen === false && launched.queued === true,
      `modal=${launched.modalOpen} queuedVisible=${launched.queued}`);

    // 5. The keyboard-launched run really runs to terminal (gateway truth).
    for (let i = 0; i < 45; i++) {
      const runs = await (await api("/api/v1/benchmark-runs")).json();
      runRow = (runs.runs || []).filter((r) => r.benchmark_id === BENCH_ID)[0];
      if (runRow && ["complete", "partial", "failed", "cancelled"].includes(runRow.status)) break;
      await sleep(2000);
    }
    check("keyboard-launched run reaches a terminal status", runRow && ["complete", "partial"].includes(runRow.status), `status=${runRow?.status}`);
  } finally {
    if (runRow?.run_id) {
      await api(`/api/v1/benchmark-runs/${runRow.run_id}`, { method: "DELETE" }).then((r) => { if (r.status === 200) log("drill run deleted"); });
    }
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "benchmark-wizard-keyboard", checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
  console.log("LIVE VALIDATION PASSED");
};

main().catch((err) => {
  console.error("benchmark-wizard-keyboard drill failed:", err.message);
  process.exit(1);
});
