#!/usr/bin/env node
// Drill: cancel-at-approval (live-run surfaces + interaction correctness).
// R14: a run cancelled while its approval floater is up must unwind — the
// floater retires, the composer unlocks, and the next send goes through
// instead of stranding in the client queue. Two cancel surfaces are locked:
// the run-level `POST /runs/:run_id/cancel` (supervisor token — fixed by
// teaching the approval broker to observe the run's CancellationToken) and
// the session-level `POST /sessions/:id/oxloop/cancel` (the Stop button's
// path — the pool's per-session flag). Before the fix the run-level path
// parked the broker for the 30-minute APPROVAL_TIMEOUT with the supervisor
// already reporting cancelled: the client's SSE stayed open, the floater
// stranded, the composer showed a disabled "Queue", and the next message
// was swallowed by a queue nothing drained.
//
// Usage:
//   npm run drill:cancel-at-approval
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL.

import { chromium } from "playwright-core";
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
const activeRunId = async (sessionId) => {
  const runs = await (await api(`/api/v1/sessions/${sessionId}/oxloop`)).json().catch(() => ({}));
  return runs?.active_run?.run_id || null;
};
const floaterUp = (page) => page.evaluate(() => !!document.querySelector(".approval-floater"));

async function waitFor(predicate, label, timeoutMs = 30000, pollMs = 500) {
  for (let i = 0; i < timeoutMs / pollMs; i++) {
    if (await predicate()) return true;
    await sleep(pollMs);
  }
  throw new Error(`timed out waiting for ${label}`);
}

/// Drive the fake provider's approval mode until the run is PARKED on its
/// approval: send "approval run" and wait for the floater. The park is stable
/// by itself — the broker holds the run until it is resolved or its 30-minute
/// timeout fires — so no approve-and-re-park dance is needed. (The drill once
/// parked on the SECOND card, exploiting the provider's old unconditional
/// tool-call loop; the sequence-aware provider (R17 fixture repair) completes
/// the run after one approval, which is the point.) Returns the active run
/// id, re-read AFTER the park (and re-verified by the caller right before the
/// cancel — the id is only meaningful for a run that is still the active
/// one).
async function parkAtSecondApproval(page, sessionId) {
  await page.locator('textarea[data-input="draft"]').fill("approval run");
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();
  await page.waitForSelector(".approval-floater", { timeout: 30000 });
  await waitFor(() => activeRunId(sessionId), "the active run");
  return activeRunId(sessionId);
}

/// Assert the full post-cancel recovery: the run unwinds server-side, the
/// dead approval cards retire client-side, and the composer accepts a real
/// follow-up send (nothing stranded in the client queue).
async function assertRecovered(page, sessionId, phase) {
  await waitFor(async () => (await activeRunId(sessionId)) === null, `${phase}: active_run to clear after cancel`, 20000, 500);
  check(`${phase}: the cancelled run unwound server-side (active_run cleared)`, true);
  await waitFor(async () => !(await floaterUp(page)), `${phase}: the approval floater to retire`, 20000, 250);
  check(`${phase}: the stranded approval floater retired`, true);
  check(`${phase}: no dropped-connection error card`, await page.evaluate(() =>
    !/connection to the gateway dropped/i.test(document.body.textContent || "")));

  await page.locator('textarea[data-input="draft"]').fill("/status");
  await waitFor(async () => {
    const state = await page.evaluate(() => {
      const button = document.querySelector('form[data-form="send-message"] button[type="submit"]');
      return { disabled: button?.disabled ?? true, label: (button?.textContent || "").trim() };
    });
    return !state.disabled && !/queue/i.test(state.label);
  }, `${phase}: the composer to unlock as Send`, 20000, 250);
  check(`${phase}: the composer unlocked (Send, not Queue)`, true);
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();
  await sleep(4000);
  const followUp = await page.evaluate(() => ({
    queued: /queued message/i.test(document.querySelector('[data-form="send-message"]')?.innerText || ""),
    replied: /session status/i.test(document.querySelector("#transcript")?.textContent || ""),
  }));
  check(`${phase}: the follow-up send was not swallowed by the queue`, followUp.queued === false, JSON.stringify(followUp));
  check(`${phase}: the follow-up slash command answered in the transcript`, followUp.replied === true, JSON.stringify(followUp));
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

  const sid = await (await api("/api/v1/sessions", { method: "POST", body: JSON.stringify({ title: "cancel-at-approval-drill" }) })).json();
  try {
    await page.reload();
    await page.waitForSelector("[data-action='select-session']", { timeout: 10000 });
    await page.evaluate(() => document.querySelectorAll("[data-action='select-session']")[0]?.click());
    await page.waitForTimeout(1500);

    // ── Phase A: the run-level cancel (the raw /runs/:id route).
    const runA = await parkAtSecondApproval(page, sid.session_id);
    check("A: the run parked at its second approval", Boolean(runA));
    const cancelA = await api(`/api/v1/runs/${encodeURIComponent(runA)}/cancel`, { method: "POST" });
    check("A: run-level cancel accepted", cancelA.status === 200, `HTTP ${cancelA.status}`);
    await assertRecovered(page, sid.session_id, "A(run-level cancel)");

    // ── Phase B: the session-level cancel (the Stop button's surface).
    const runB = await parkAtSecondApproval(page, sid.session_id);
    check("B: the run parked at its second approval", Boolean(runB));
    const cancelB = await api(`/api/v1/sessions/${sid.session_id}/oxloop/cancel`, { method: "POST", body: "{}" });
    check("B: oxloop cancel accepted", cancelB.status === 200, `HTTP ${cancelB.status}`);
    await assertRecovered(page, sid.session_id, "B(oxloop cancel)");
  } finally {
    await api(`/api/v1/sessions/${sid.session_id}`, { method: "DELETE" }).catch(() => {});
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "cancel-at-approval", checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
  console.log("LIVE VALIDATION PASSED");
};

main().catch((err) => {
  console.error("cancel-at-approval drill failed:", err.message);
  process.exit(1);
});
