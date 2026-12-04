#!/usr/bin/env node
// Drill: steering under load (live-run surfaces). The composer's three
// mid-run affordances — Queue, Steer, Stop — against a REAL slow stream (the
// fake provider's `slow` mode, ~12s), across both ownership tiers:
//
//   Tier 1 (this client owns the stream): the composer's Steer button queues
//   the draft client-side with priority; the queue drains at finalize,
//   steer-first. Queue submits a normal follow-up behind it. Stop cancels
//   the local stream (partial text kept, no error card, composer unlocks).
//
//   Tier 2 (a run is active but NOT locally owned — the after-reload state):
//   the composer swaps to the gateway surfaces — Steer posts
//   `delivery: "inject"` (appended to the transcript AND armed in the
//   session inbox; the waiter runs it as the very next turn, ahead of
//   followups — R15's fix: the runner never re-reads the transcript
//   mid-run, so the armed inbox item is what guarantees the steered
//   question is answered).
//
// Usage:
//   npm run drill:steering-under-load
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
const history = async (sessionId) =>
  ((await (await api(`/api/v1/sessions/${sessionId}/history`)).json().catch(() => ({ history: [] }))).history) || [];
const activeRun = async (sessionId) =>
  (await (await api(`/api/v1/sessions/${sessionId}/oxloop`)).json().catch(() => ({})))?.active_run?.run_id || null;
const transcriptText = (page) => page.evaluate(() => document.querySelector("#transcript")?.textContent || "");

async function waitFor(predicate, label, timeoutMs = 60000, pollMs = 500) {
  for (let i = 0; i < timeoutMs / pollMs; i++) {
    if (await predicate()) return true;
    await sleep(pollMs);
  }
  throw new Error(`timed out waiting for ${label}`);
}

/// True when the last occurrence of `marker` in the history has a
/// non-empty assistant reply after it.
const answered = async (sessionId, marker) => {
  const msgs = await history(sessionId);
  for (let i = msgs.length - 1; i >= 0; i--) {
    if ((msgs[i].content || "").includes(marker)) {
      return msgs.slice(i + 1).some((m) => m.role === "assistant" && (m.content || "").trim().length > 0);
    }
  }
  return false;
};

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

  const sid = await (await api("/api/v1/sessions", { method: "POST", body: JSON.stringify({ title: "steering-drill" }) })).json();
  try {
    await page.reload();
    await page.waitForSelector("[data-action='select-session']", { timeout: 10000 });
    await page.evaluate((id) => {
      const row = [...document.querySelectorAll("[data-action='select-session']")].find((b) => b.dataset.session === id);
      (row || document.querySelectorAll("[data-action='select-session']")[0])?.click();
    }, sid.session_id);
    await page.waitForTimeout(1500);

    // ── Phase A: this client owns the stream (Queue + Steer + Stop).
    await page.locator('textarea[data-input="draft"]').fill("slow run marker one");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    await waitFor(async () => /Slow token/i.test(await transcriptText(page)), "the slow stream to become visible", 30000, 250);
    check("A: the slow stream is visibly in flight mid-run", true);
    const affordances = await page.evaluate(() => ({
      steer: !!document.querySelector('[data-action="steer-message"]'),
      stop: !!document.querySelector('[data-action="stop-stream"]'),
      queueLabel: /Queue/.test(document.querySelector('[data-form="send-message"] button[type="submit"]')?.textContent || ""),
    }));
    check("A: the composer offers Queue / Steer / Stop mid-run", affordances.steer && affordances.stop && affordances.queueLabel,
      JSON.stringify(affordances));

    // Steer (client priority queue) mid-stream.
    await page.locator('textarea[data-input="draft"]').fill("STEERX priority question");
    await page.locator('[data-action="steer-message"]').click();
    await sleep(800);
    const steerChip = await page.evaluate(() => /steer/i.test((document.querySelector('[data-form="send-message"]')?.innerText || "")) && /STEERX/.test(document.querySelector('[data-form="send-message"]')?.innerText || ""));
    check("A: the steered draft joined the queue with Steer priority", steerChip);

    // Queue a follow-up behind it.
    await page.locator('textarea[data-input="draft"]').fill("QUEUEX follow up after");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    await sleep(800);
    const queueChip = await page.evaluate(() => /2 queued messages/i.test(document.querySelector('[data-form="send-message"]')?.innerText || ""));
    check("A: the follow-up queued behind the steer (2 queued)", queueChip);

    // Drain: the current run finishes, then the steer runs, then the queue.
    await waitFor(() => answered(sid.session_id, "STEERX"), "the steered message to be answered", 90000, 1000);
    check("A: the steered message ran and was answered", true);
    await waitFor(() => answered(sid.session_id, "QUEUEX"), "the queued follow-up to be answered", 90000, 1000);
    check("A: the queued follow-up ran and was answered", true);
    const msgs = await history(sid.session_id);
    const steerUser = msgs.findIndex((m) => (m.content || "").includes("STEERX"));
    const queueUser = msgs.findIndex((m) => (m.content || "").includes("QUEUEX"));
    check("A: steer ran ahead of the queued follow-up", steerUser >= 0 && queueUser >= 0 && steerUser < queueUser,
      `steerUser=${steerUser} queueUser=${queueUser}`);

    // Stop mid-stream on a fresh slow run.
    await page.locator('textarea[data-input="draft"]').fill("slow run two");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    await waitFor(async () => (await transcriptText(page)).match(/Slow token/gi)?.length >= 2, "the second slow stream in flight", 30000, 250);
    await page.locator('[data-action="stop-stream"]').click();
    await waitFor(async () => (await activeRun(sid.session_id)) === null, "the stopped run to clear", 30000, 500);
    await sleep(2000);
    const stopState = await page.evaluate(() => ({
      cancelled: /cancelled/i.test(document.querySelector("#transcript")?.textContent?.slice(-300) || ""),
      dropped: /connection to the gateway dropped/i.test(document.body.textContent || ""),
      sendLabel: /Send/.test(document.querySelector('[data-form="send-message"] button[type="submit"]')?.textContent || ""),
    }));
    check("A: Stop cancelled the run cleanly (cancelled bubble, no drop card)", stopState.cancelled && !stopState.dropped, JSON.stringify(stopState));
    check("A: the composer unlocked after Stop", stopState.sendLabel, JSON.stringify(stopState));

    // ── Phase B: reload mid-run — the gateway surfaces take over.
    await page.locator('textarea[data-input="draft"]').fill("slow run three");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    await sleep(1500);
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForSelector("[data-action='select-session']", { timeout: 15000 });
    await sleep(1500);
    await page.evaluate((id) => {
      const row = [...document.querySelectorAll("[data-action='select-session']")].find((b) => b.dataset.session === id);
      (row || document.querySelectorAll("[data-action='select-session']")[0])?.click();
    }, sid.session_id);
    await sleep(2000);
    const gatewayButtons = await page.evaluate(() => ({
      steer: !!document.querySelector('[data-action="steer-active-run"]'),
      queue: !!document.querySelector('[data-action="queue-active-run"]'),
    }));
    check("B: after a reload the composer swaps to the gateway steer/queue", gatewayButtons.steer && gatewayButtons.queue, JSON.stringify(gatewayButtons));

    await page.locator('textarea[data-input="draft"]').fill("INJECTX steer mid turn");
    await page.locator('[data-action="steer-active-run"]').click();
    await sleep(1000);
    const landed = (await history(sid.session_id)).some((m) => (m.content || "").includes("INJECTX"));
    check("B: the inject landed in the transcript immediately", landed);
    // R15: the armed inbox item guarantees the steered question is answered —
    // the current turn finishes, then the waiter runs it as the next turn.
    await waitFor(() => answered(sid.session_id, "INJECTX"), "the injected steer to be answered by the waiter", 90000, 1000);
    check("B: the injected steer ran as the next turn and was answered", true);
    const noDrop = await page.evaluate(() => !/connection to the gateway dropped/i.test(document.body.textContent || ""));
    check("B: no dropped-connection card through the whole journey", noDrop);
  } finally {
    await api(`/api/v1/sessions/${sid.session_id}`, { method: "DELETE" }).catch(() => {});
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "steering-under-load", checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
  console.log("LIVE VALIDATION PASSED");
};

main().catch((err) => {
  console.error("steering-under-load drill failed:", err.message);
  process.exit(1);
});
