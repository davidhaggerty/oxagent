#!/usr/bin/env node
// Drill: plan-mode round-trip (workflow-coverage lens). The gating contract —
// read-only until a plan is approved — walked end to end against a real run
// driven by the fake provider's `plan mode` state machine (role-sequence:
// turn 1 a `write` tool call that plan mode BLOCKS, turn 2 the plan prose,
// turn 3+ a real write). The round-trip: /plan arms the gate (the amber Plan
// pill renders only while armed); the model's mutating call is blocked
// ("blocked by plan mode" chip + the read-only tool surface); the no-tool
// final answer surfaces the plan as an approval floater ("Proposed plan" body
// + "Approve plan"); approving clears the override (the pill retires),
// re-injects the plan, and unlocks the FULL surface — the very next mutating
// call executes and lands on disk.
//
// Usage:
//   npm run drill:plan-mode-round-trip
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL.

import { chromium } from "playwright-core";
import { execSync } from "node:child_process";
import { probeGateway, GATEWAY, TOKEN, HARNESS } from "./lib.mjs";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const api = (path, options = {}) =>
  fetch(`${GATEWAY}${path}`, { ...options, headers: { "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}`, ...(options.headers || {}) } });
const activeRun = async (sessionId) =>
  (await (await api(`/api/v1/sessions/${sessionId}/oxloop`)).json().catch(() => ({})))?.active_run?.run_id || null;
const fileExists = (root, name) => {
  try { return execSync(`ls "${root}"`).toString().split("\n").includes(name); } catch { return false; }
};
const toggleState = (page) => page.evaluate(() => {
  const t = document.querySelector('[data-action="toggle-plan-mode"]');
  return t ? { pressed: t.getAttribute("aria-pressed"), active: t.classList.contains("is-active") } : null;
});
const floater = (page) => page.evaluate(() => {
  const f = document.querySelector(".approval-floater");
  return f ? f.innerText : null;
});

async function waitFor(predicate, label, timeoutMs = 90000, pollMs = 1000) {
  for (let i = 0; i < timeoutMs / pollMs; i++) {
    if (await predicate()) return true;
    await sleep(pollMs);
  }
  throw new Error(`timed out waiting for ${label}`);
}

const main = async () => {
  await probeGateway();

  const browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  await page.addInitScript((token) => {
    localStorage.setItem("oxagent.gatewayToken", token);
    localStorage.removeItem("oxagent.selectedSession");
  }, TOKEN);
  await page.goto(HARNESS, { waitUntil: "domcontentloaded" });
  await page.waitForTimeout(1800);

  const sid = await (await api("/api/v1/sessions", { method: "POST", body: JSON.stringify({ title: "plan-mode-drill" }) })).json();
  try {
    await page.reload();
    await page.waitForSelector("[data-action='select-session']", { timeout: 10000 });
    await page.evaluate((id) => {
      const row = [...document.querySelectorAll("[data-action='select-session']")].find((b) => b.dataset.session === id);
      (row || document.querySelectorAll("[data-action='select-session']")[0])?.click();
    }, sid.session_id);
    await page.waitForTimeout(1500);

    // ── 1. Arm the gate: /plan is the idle entry (the footer carries no Plan
    // button); the amber pill MATERIALIZES once the mode is on.
    await page.locator('textarea[data-input="draft"]').fill("/plan on");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    await waitFor(async () => (await toggleState(page))?.pressed === "true", "the armed Plan pill", 30000, 500);
    const armed = await toggleState(page);
    check("arming /plan on materializes the amber pill (active + pressed)", armed?.pressed === "true" && armed?.active, JSON.stringify(armed));

    // ── 2. The gated run: the model's mutating call is BLOCKED.
    await page.locator('textarea[data-input="draft"]').fill("plan mode please");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    // The blocked row renders as a failed tool row (auto-opened) whose error
    // carries the plan-mode hold message; the concise runner-side summary is
    // "blocked by plan mode".
    await waitFor(async () => /blocked by plan mode|file changes are blocked until the plan is approved/i.test(await page.evaluate(() => document.querySelector("#transcript")?.textContent || "")),
      "the blocked-mutation chip", 60000, 500);
    check("the gated run blocks the mutating call (chip)", true);

    // ── 3. The plan surfaces as the approval floater with an Approve plan button.
    await waitFor(async () => !!(await floater(page)), "the plan approval floater", 60000, 500);
    const planFloater = await floater(page);
    check("the plan approval floater shows the plan body", /proposed plan/i.test(planFloater) && /here is my plan|step one/i.test(planFloater),
      (planFloater || "").slice(0, 90).replace(/\n/g, " | "));
    check("the floater offers Approve plan + Deny", /approve plan/i.test(planFloater) && /deny/i.test(planFloater), (planFloater || "").slice(0, 90).replace(/\n/g, " | "));

    // ── 4. Approve: the override clears, the armed-only pill retires, the run continues.
    await page.evaluate(() => {
      const b = [...document.querySelectorAll(".approval-floater button")].find((bb) => /approve plan/i.test(bb.textContent || ""));
      b?.click();
    });
    await waitFor(async () => (await toggleState(page)) === null, "the armed-only Plan pill to retire after approval", 30000, 500);
    check("approving the plan clears the override (pill retired)", true);

    // ── 5. The FULL surface is unlocked: the next mutating call executes.
    await waitFor(async () => (await floater(page)) !== null && /approve|allow/i.test(await floater(page)),
      "the post-approval write approval", 60000, 1000);
    const writeFloater = await floater(page);
    check("the unlocked surface reaches a NEW approval (the write executes)", /approve|allow/i.test(writeFloater), (writeFloater || "").slice(0, 90).replace(/\n/g, " | "));
    await page.evaluate(() => {
      const b = [...document.querySelectorAll(".approval-floater button")].find((bb) => /approve/i.test(bb.textContent || ""));
      b?.click();
    });
    await waitFor(async () => !(await activeRun(sid.session_id)) && fileExists(sid.project_root, "approval-drill.txt"),
      "the run to complete and the file to land", 90000, 1000);
    check("the post-approval write landed on disk (workspace truth)", true);

    const final = await page.evaluate(() => ({
      hasFinalAnswer: /here is my plan|step three/i.test(document.querySelector("#transcript")?.textContent?.slice(-400) || ""),
      dropped: /connection to the gateway dropped/i.test(document.body.textContent || ""),
    }));
    check("the run completed with a final answer", final.hasFinalAnswer);
    check("no dropped-connection card through the round-trip", !final.dropped);
  } finally {
    await api(`/api/v1/sessions/${sid.session_id}`, { method: "DELETE" }).catch(() => {});
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "plan-mode-round-trip", checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
  console.log("LIVE VALIDATION PASSED");
};

main().catch((err) => {
  console.error("plan-mode-round-trip drill failed:", err.message);
  process.exit(1);
});