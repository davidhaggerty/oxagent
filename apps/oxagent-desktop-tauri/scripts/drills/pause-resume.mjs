#!/usr/bin/env node
// Drill: pause/resume a supervised run (interaction-correctness lens). The
// Command Center's operator verbs walked end to end against a real run: an
// approval-mode run parks at its floater, Pause flips the run's OWN card to
// `paused` (Resume replaces Pause; the toast names the boundary semantics),
// the run holds paused across an approval resolved WHILE paused (the write
// lands — workspace truth — but the loop still holds; no final answer yet),
// and Resume continues the run to completion (the card leaves the Command
// Center, active_run clears, the final answer renders). Every state flip is
// verified against SERVER truth (/api/v1/command-center, /sessions/:id/oxloop),
// not just the card DOM. The card is targeted by run id — the Command Center
// lists EVERY active run, so index-based selectors hit the wrong card.
//
// No product defect was found in the walk; the drill locks the journey. (The
// cycle DID repair the fake provider: approval mode now sequences on the last
// NON-system message — the assembled request carries a trailing system brief
// after the user turn, and the old unconditional tool-call beat made any
// abandoned approval run re-request its write on every 30-minute broker
// timeout, forever.)
//
// Usage:
//   npm run drill:pause-resume
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL.

import { chromium } from "playwright-core";
import { probeGateway, gateway } from "./lib.mjs";
import { execSync } from "node:child_process";

const HARNESS = process.env.OXMARK_HARNESS_URL || "http://127.0.0.1:5173";
const TOKEN = process.env.OXAGENT_GATEWAY_TOKEN || (() => { throw new Error("OXAGENT_GATEWAY_TOKEN is required — the gateway no longer has a default token. Derive an isolated config with scripts/make-isolated-config.sh and export OXAGENT_GATEWAY_TOKEN from its output."); })();
const WORKSPACE = process.env.OXAGENT_WORKSPACE || "/tmp/oxagent-ui-loop/workspace";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function waitFor(page, predicate, label, timeoutMs = 60000, pollMs = 500) {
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
  const api = (path, options = {}) =>
    gateway(path, options);
  const fileLanded = (root) => {
    try { return execSync(`ls "${root}/approval-drill.txt" 2>/dev/null`).toString().trim().length > 0; } catch { return false; }
  };
  const toasts = () =>
    page.evaluate(() => [...document.querySelectorAll("[class*=toast]")].map((t) => t.textContent.replace(/\s+/g, " ").trim()));
  const card = (runId) =>
    page.evaluate((id) => {
      const c = document.querySelector(`.cc-card[data-run="${id}"]`);
      if (!c) return null;
      return {
        status: c.querySelector(".cc-status")?.textContent.trim(),
        pausedClass: c.className.includes("cc-card--paused"),
        buttons: [...c.querySelectorAll(".cc-card-controls button")].map((b) => b.textContent.trim()),
      };
    }, runId);
  const ccStatus = async (runId) =>
    ((await (await api("/api/v1/command-center")).json()).runs || []).find((r) => r.run_id === runId)?.status ?? null;
  const clickControl = (runId, action) =>
    page.evaluate(({ id, action }) => {
      document.querySelector(`.cc-card[data-run="${id}"] [data-action="${action}"]`)?.click();
    }, { id: runId, action });

  let sid = null;
  try {
    await page.addInitScript((token) => {
      localStorage.setItem("oxagent.gatewayToken", token);
      localStorage.removeItem("oxagent.selectedSession");
    }, TOKEN);
    await page.goto(HARNESS, { waitUntil: "domcontentloaded" });
    await page.waitForTimeout(1500);
    sid = (await (await api("/api/v1/sessions", { method: "POST", body: JSON.stringify({ title: "pause-resume-drill" }) })).json()).session_id;
    const sessionMeta = await (await api(`/api/v1/sessions/${sid}`)).json();
    const root = sessionMeta.project_root || WORKSPACE;
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForTimeout(1500);
    await page.evaluate((id) => {
      [...document.querySelectorAll("[data-action='select-session']")].find((b) => b.dataset.session === id)?.click();
    }, sid);
    await page.waitForTimeout(800);

    // ── 1. Launch an approval-mode run; it parks at the floater.
    await page.locator('textarea[data-input="draft"]').fill("approval please");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    await waitFor(page, () => page.evaluate(() => !!document.querySelector(".approval-floater")), "the approval floater");
    const runs = await (await api(`/api/v1/sessions/${sid}/oxloop`)).json();
    const runId = runs?.active_run?.run_id;
    check("approval-mode run parks at its floater (run registered)", Boolean(runId), JSON.stringify(runs?.active_run?.status));

    // ── 2. The Command Center card: running, Pause + Cancel offered. The
    //       panel re-renders on its 2s poll — poll the FULL condition instead
    //       of a waitFor-then-single-shot read (that race read null between
    //       renders).
    await page.evaluate(() => document.querySelector('[data-action="command-window"]')?.click());
    await waitFor(page, async () => {
      const c = await card(runId);
      return c?.status === "running" && c?.buttons.includes("Pause") && c?.buttons.includes("Cancel");
    }, "the run's Command Center card (running, Pause + Cancel)", 15000);
    check("Command Center card shows the run running with Pause + Cancel", true);

    // ── 3. Pause: the card flips to paused (UI + server), Resume replaces Pause.
    await clickControl(runId, "command-pause");
    await waitFor(page, async () => (await card(runId))?.status === "paused", "the card to flip to paused", 15000);
    const pausedCard = await card(runId);
    check("pause flips the card to paused (Resume replaces Pause)",
      pausedCard?.status === "paused" && pausedCard?.pausedClass && pausedCard?.buttons.includes("Resume") && !pausedCard?.buttons.includes("Pause"), JSON.stringify(pausedCard));
    await waitFor(page, async () => (await ccStatus(runId)) === "paused", "the server snapshot to report paused", 15000);
    check("pause is server truth (command-center status paused)", true);
    check("pause toast names the boundary semantics", (await toasts()).some((t) => /run paused/i.test(t)), JSON.stringify((await toasts()).slice(-2)));

    // ── 4. Approve the floater WHILE paused: the write lands, the loop HOLDS.
    await page.evaluate(() => document.querySelector('[data-action="center-tab"][data-tab="chat"]')?.click());
    await waitFor(page, () => page.evaluate(() => !!document.querySelector(".approval-floater")), "the floater to still be up while paused", 10000);
    await page.locator(".approval-floater button").filter({ hasText: /approve/i }).first().click();
    await waitFor(page, () => fileLanded(root), "the approved write to land", 30000);
    check("approving while paused lands the write (workspace truth)", true);
    await page.evaluate(() => document.querySelector('[data-action="command-window"]')?.click());
    await waitFor(page, async () => (await card(runId))?.status === "paused", "the run to hold paused after the approval", 20000);
    const holdState = await page.evaluate(() =>
      !/stream is alive/i.test(document.querySelector("#transcript")?.textContent || ""));
    check("the run still holds paused after the approval (no final answer yet)", (await ccStatus(runId)) === "paused" && holdState);

    // ── 5. Resume: the run continues to completion.
    await clickControl(runId, "command-resume");
    await waitFor(page, async () => (await card(runId))?.status === "running", "the card to flip back to running", 15000);
    check("resume flips the card back to running", (await toasts()).some((t) => /run resumed/i.test(t)), JSON.stringify((await toasts()).slice(-2)));
    await page.evaluate(() => document.querySelector('[data-action="center-tab"][data-tab="chat"]')?.click());
    await waitFor(page, () => page.evaluate(() => /stream is alive/i.test(document.querySelector("#transcript")?.textContent || "")), "the final answer after resume", 60000, 1000);
    check("the run completes with its final answer after resume", true);
    await waitFor(page, async () => (await (await api(`/api/v1/sessions/${sid}/oxloop`)).json())?.active_run == null, "active_run to clear", 20000);
    check("the run leaves the active surface (active_run null)", true);
    // Idle-composer signature: the submit button reads "Send" again (the
    // active-run composer renders Queue/Steer/Stop). It may be disabled — an
    // empty draft disables Send by design — the LABEL is the state signal.
    await waitFor(page, () => page.evaluate(() => {
        const label = document.querySelector('form[data-form="send-message"] button[type="submit"]')?.textContent.trim();
        const dropped = /connection to the gateway dropped/i.test(document.body.textContent || "");
        return label === "Send" && !dropped;
      }), "the composer to return to its idle Send state without a drop card", 15000);
    check("composer idle (Send label) and no drop card after completion", true);
  } finally {
    if (sid) await api(`/api/v1/sessions/${sid}`, { method: "DELETE" }).catch(() => {});
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "pause-resume", checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
  console.log("LIVE VALIDATION PASSED");
};

main().catch((err) => {
  console.error("pause-resume drill failed:", err.message);
  process.exit(1);
});
