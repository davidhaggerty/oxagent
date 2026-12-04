#!/usr/bin/env node
// Drill: disclosure state survives every render path (transcript-ui cycles
// 2 + 4). The operator report: "if I scroll up in the transcript and expand a
// thought, it collapses on some set interval like a refresh." The walk drives
// the REAL rendered app against a REAL gateway with the fake provider:
// complete a reasoning turn, expand the persisted thought, then push the app
// through the render cadences that used to collapse it — the mid-run
// background-refresh window (~3s full renders while a second run streams),
// the terminal transition (live bubble → persisted rows, a wholesale section
// re-render), and a session switch + back — asserting the expansion is open
// At every sample. Adds the live→persisted handoff beat: expand a
// LIVE trace mid-stream; when the run finalizes, the persisted row that
// Replaces it must carry the expansion. Adds the expand-all /
// collapse-all sweep beats: the header controls sweep every persisted trace
// shut/open, the sweep survives the next run's refresh renders, and a row
// that arrives after the sweep takes its own collapsed default. Screenshot
// evidence lands in .oxagent/transcript-ui-evidence/c4-<date>/.
//
// Usage:
//   npm run drill:details-intent
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL.

import { chromium } from "playwright-core";
import { mkdirSync } from "node:fs";
import { probeGateway, gateway, createSession, deleteSession } from "./lib.mjs";

const HARNESS = process.env.OXMARK_HARNESS_URL || "http://127.0.0.1:5173";
const TOKEN = process.env.OXAGENT_GATEWAY_TOKEN || (() => { throw new Error("OXAGENT_GATEWAY_TOKEN is required — derive an isolated config with scripts/make-isolated-config.sh and export OXAGENT_GATEWAY_TOKEN from its output."); })();
const EVIDENCE = process.env.OXAGENT_EVIDENCE_DIR
  || new URL("../../../.oxagent/transcript-ui-evidence/c4-2026-09-22/", import.meta.url).pathname;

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
  mkdirSync(EVIDENCE, { recursive: true });

  const browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  const api = (path, options = {}) => gateway(path, options);
  const firstTrace = (open) =>
    page.evaluate((wantOpen) => {
      const el = document.querySelector('#transcript details[data-details-key^="reasoning:msg:"]');
      return el ? el.hasAttribute("open") === wantOpen : null;
    }, open);
  const traceState = () =>
    page.evaluate(() => {
      const el = document.querySelector('#transcript details[data-details-key^="reasoning:msg:"]');
      return el ? { open: el.hasAttribute("open"), key: el.dataset.detailsKey } : null;
    });

  let sid = null;
  let otherSid = null;
  try {
    await page.addInitScript((token) => {
      localStorage.setItem("oxagent.gatewayToken", token);
      localStorage.removeItem("oxagent.selectedSession");
    }, TOKEN);
    await page.goto(HARNESS, { waitUntil: "domcontentloaded" });
    await page.waitForTimeout(1500);
    sid = await createSession("details-intent-drill");
    // The sidebar renders from the boot-time session list — reload so the
    // created thread exists to select (the pause-resume pattern).
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForTimeout(1500);
    await page.evaluate((id) => {
      [...document.querySelectorAll("[data-action='select-session']")].find((b) => b.dataset.session === id)?.click();
    }, sid);
    await page.waitForTimeout(800);

    // ── 1. Complete a reasoning turn so a PERSISTED thought row exists.
    await page.locator('textarea[data-input="draft"]').fill("reasoning please");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    await waitFor(page, async () =>
      (await (await api(`/api/v1/sessions/${sid}/oxloop`)).json())?.active_run == null, "run 1 to finish");
    await waitFor(page, () => page.evaluate(() =>
      !!document.querySelector('#transcript details[data-details-key^="reasoning:msg:"]')), "the persisted reasoning trace", 15000);
    check("a persisted reasoning trace renders after the run", true);
    // ── the collapsed row carries its newest line as the
    //    at-a-glance signal (mask-faded preview in the summary).
    const previewText = await page.evaluate(() =>
      document.querySelector('#transcript details[data-details-key^="reasoning:msg:"] .reasoning-preview')?.textContent || null);
    check("the collapsed persisted thought shows its newest line",
      Boolean(previewText && previewText.trim()), JSON.stringify(previewText));

    // ── 2. The operator expands the thought (scroll-up + click).
    await page.locator('#transcript details[data-details-key^="reasoning:msg:"] summary').first().click();
    await waitFor(page, () => firstTrace(true), "the trace to open on click", 5000);
    check("clicking the summary expands the thought", true);

    // ── 3. Second run goes active: the ~3s background-refresh window fires
    //       full renders while streaming. Sample the expansion throughout —
    //       every sample must read open.
    await page.locator('textarea[data-input="draft"]').fill("again reasoning please");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    // The run registers after the gateway spawns its worker — wait for it to
    // actually start before sampling, or the loop below would see no active
    // run and break on its first iteration.
    await waitFor(page, async () =>
      ((await (await api(`/api/v1/sessions/${sid}/oxloop`)).json())?.active_run) != null, "run 2 to start", 20000);
    let midRunSamples = 0;
    let midRunClosed = 0;
    const midRunDeadline = Date.now() + 12000;
    while (Date.now() < midRunDeadline) {
      const state = await traceState();
      const stillRunning = ((await (await api(`/api/v1/sessions/${sid}/oxloop`)).json())?.active_run) != null;
      if (state) {
        midRunSamples++;
        if (!state.open) midRunClosed++;
      }
      if (!stillRunning) break;
      await sleep(700);
    }
    check("the expansion survives mid-run background-refresh renders",
      midRunSamples > 0 && midRunClosed === 0, `samples=${midRunSamples} closed=${midRunClosed}`);

    // ── 4. Terminal transition: the live bubble folds into persisted rows —
    //       a wholesale section re-render and the heaviest single paint.
    await waitFor(page, async () =>
      (await (await api(`/api/v1/sessions/${sid}/oxloop`)).json())?.active_run == null, "run 2 to finish");
    await page.waitForTimeout(1500);
    check("run 2 completed its own persisted reasoning trace",
      await page.evaluate(() => document.querySelectorAll('#transcript details[data-details-key^="reasoning:msg:"]').length) >= 2);
    check("the expansion survives the terminal transition", await firstTrace(true) === true, JSON.stringify(await traceState()));

    // ── 5. Session switch away + back: the full-render path with a fresh
    //       transcript paint.
    otherSid = await createSession("details-intent-drill-other");
    await page.evaluate((id) => {
      [...document.querySelectorAll("[data-action='select-session']")].find((b) => b.dataset.session === id)?.click();
    }, otherSid);
    await page.waitForTimeout(1200);
    await page.evaluate((id) => {
      [...document.querySelectorAll("[data-action='select-session']")].find((b) => b.dataset.session === id)?.click();
    }, sid);
    await waitFor(page, () => page.evaluate(() =>
      !!document.querySelector('#transcript details[data-details-key^="reasoning:msg:"]')), "the trace to render after switching back", 15000);
    check("the expansion survives a session switch + back", await firstTrace(true) === true, JSON.stringify(await traceState()));

    // ── 6. — the live→persisted handoff: expand a LIVE trace
    //       mid-run; when the run finalizes, the persisted row that replaces
    //       it must carry the expansion instead of snapping shut (the
    // Red run's `{"open":false,"key":"reasoning:msg:14"}` at
    //       terminal).
    await page.locator('textarea[data-input="draft"]').fill("and reasoning please");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    await waitFor(page, () => page.evaluate(() =>
      !!document.querySelector('#transcript details[data-details-key^="reasoning:live:"]')), "the live reasoning trace to stream in", 30000);
    await page.locator('#transcript details[data-details-key^="reasoning:live:"] summary').first().click();
    await waitFor(page, () => page.evaluate(() =>
      document.querySelector('#transcript details[data-details-key^="reasoning:live:"]')?.hasAttribute("open") === true),
      "the live trace to open on click", 5000);
    check("clicking the live streaming thought expands it", true);

    await waitFor(page, async () =>
      (await (await api(`/api/v1/sessions/${sid}/oxloop`)).json())?.active_run == null, "run 3 to finish");
    await waitFor(page, () => page.evaluate(() =>
      document.querySelectorAll('#transcript details[data-details-key^="reasoning:msg:"]').length >= 3), "run 3's persisted reasoning trace", 15000);
    const handoff = await page.evaluate(() => {
      const rows = [...document.querySelectorAll('#transcript details[data-details-key^="reasoning:msg:"]')];
      const last = rows[rows.length - 1];
      return { count: rows.length, lastOpen: last ? last.hasAttribute("open") === true : false, key: last?.dataset.detailsKey };
    });
    check("run 3's persisted trace carries the live expansion (handoff)",
      handoff.lastOpen, JSON.stringify(handoff));

    await page.screenshot({ path: `${EVIDENCE}/drill-expanded-survives.png`, fullPage: false });
    await page.screenshot({ path: `${EVIDENCE}/drill-handoff-carries.png`, fullPage: false });

    // ── 7. — the expand-all / collapse-all sweep:
    //       the sweep lives on the transcript's right-click menu; it flips
    //       every keyed disclosure in the transcript at once and rides the
    //       intent book like a hand toggle, so it must also survive the next
    //       run's background-refresh renders while rows that arrive AFTER the
    //       sweep take their own defaults.
    const transcriptDetails = () => page.evaluate(() => {
      const els = [...document.querySelectorAll('#transcript details[data-details-key^="reasoning:msg:"]')];
      return { count: els.length, allOpen: els.length > 0 && els.every((el) => el.open), anyOpen: els.some((el) => el.open) };
    });
    const sweep = async (action) => {
      // Right-click the transcript background, then click the menu row.
      await page.evaluate(() => {
        document.querySelector("#transcript").dispatchEvent(
          new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 400, clientY: 300 }),
        );
      });
      await waitFor(page, () => page.evaluate(() =>
        Boolean(document.querySelector("#threadContextMenu [data-action='transcript-expand-all']"))), "the transcript sweep menu", 10000);
      await page.click(`#threadContextMenu [data-action='${action}']`);
      await page.waitForTimeout(400);
    };
    await sweep("transcript-collapse-all");
    const collapsed = await transcriptDetails();
    check("collapse-all closes every persisted trace", collapsed.count >= 3 && !collapsed.anyOpen, JSON.stringify(collapsed));

    await sweep("transcript-expand-all");
    await page.waitForTimeout(400);
    const expanded = await transcriptDetails();
    check("expand-all opens every persisted trace", expanded.count >= 3 && expanded.allOpen, JSON.stringify(expanded));
    await page.screenshot({ path: `${EVIDENCE}/drill-sweep-expanded.png`, fullPage: false });

    // Run 4 streams while the sweep is armed: the pre-existing rows must stay
    // open through the background-refresh renders; run 4's own trace lands
    // collapsed (the sweep is one-shot — later rows take their own defaults).
    await page.locator('textarea[data-input="draft"]').fill("reasoning please once more");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    await waitFor(page, async () =>
      (await (await api(`/api/v1/sessions/${sid}/oxloop`)).json())?.active_run == null, "run 4 to finish");
    await waitFor(page, () => page.evaluate(() =>
      document.querySelectorAll('#transcript details[data-details-key^="reasoning:msg:"]').length >= 4), "run 4's persisted reasoning trace", 15000);
    await page.waitForTimeout(1200);
    const afterRun = await page.evaluate(() => {
      const rows = [...document.querySelectorAll('#transcript details[data-details-key^="reasoning:msg:"]')];
      return {
        count: rows.length,
        oldOpen: rows.slice(0, 3).every((el) => el.open),
        newClosed: rows.length > 3 ? !rows[3].open : null,
      };
    });
    check("the sweep survives run 4's refresh renders",
      afterRun.count >= 4 && afterRun.oldOpen, JSON.stringify(afterRun));
    check("run 4's own trace takes its collapsed default", afterRun.newClosed === true, JSON.stringify(afterRun));
    await page.screenshot({ path: `${EVIDENCE}/drill-sweep-survives-new-turn.png`, fullPage: false });

    await sweep("transcript-collapse-all");
    const reswept = await transcriptDetails();
    check("collapse-all sweeps the grown transcript back shut", reswept.count >= 4 && !reswept.anyOpen, JSON.stringify(reswept));
  } finally {
    if (sid) await deleteSession(sid).catch(() => {});
    if (otherSid) await deleteSession(otherSid).catch(() => {});
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "details-intent", checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
  console.log("LIVE VALIDATION PASSED");
};

main().catch((err) => {
  console.error("details-intent drill failed:", err.message);
  process.exit(1);
});
