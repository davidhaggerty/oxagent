#!/usr/bin/env node
// Drill: archive affordance journey (state-transitions lens). The archived-
// thread lifecycle walked end to end in the real browser: right-click →
// "Archive Thread" → confirm drops the rail row (server: archived list gains,
// active list loses), the toast's Undo affordance reverses it, re-archiving
// plus API seeds push the archive past the >5 threshold so the modal's filter
// input renders, the filter narrows by title fragment and clearing restores,
// Restore removes the row in place (modal stays open) and the thread reappears
// in the rail, and Open unarchives + selects the thread straight into chat.
// Every transition is verified against SERVER truth (GET /sessions vs
// GET /sessions?archived=true), not just the DOM.
//
// No product defect was found in the walk; the drill locks the journey.
//
// Usage:
//   npm run drill:archive-affordance
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL.

import { chromium } from "playwright-core";
import { probeGateway, gateway } from "./lib.mjs";

const HARNESS = process.env.OXMARK_HARNESS_URL || "http://127.0.0.1:5173";
const TOKEN = process.env.OXAGENT_GATEWAY_TOKEN || (() => { throw new Error("OXAGENT_GATEWAY_TOKEN is required — the gateway no longer has a default token. Derive an isolated config with scripts/make-isolated-config.sh and export OXAGENT_GATEWAY_TOKEN from its output."); })();

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function waitFor(page, predicate, label, timeoutMs = 20000, pollMs = 300) {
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
  const create = async (title) =>
    (await (await gateway("/api/v1/sessions", { method: "POST", body: JSON.stringify({ title }) })).json()).session_id;
  const lists = async () => ({
    active: new Set(((await (await gateway("/api/v1/sessions")).json()).sessions || []).map((s) => s.session_id)),
    archived: new Set(((await (await gateway("/api/v1/sessions?archived=true")).json()).sessions || []).map((s) => s.session_id)),
  });
  const railHas = (sid) =>
    page.evaluate((id) => [...document.querySelectorAll("[data-action='select-session']")].some((b) => b.dataset.session === id), sid);
  const modalRow = (sid) =>
    page.evaluate((id) => !!document.querySelector(`#modal[open] [data-context="archived-thread"][data-session="${id}"]`), sid);
  const rightClickCard = async (sid) => {
    await page.evaluate((id) => {
      [...document.querySelectorAll("[data-action='select-session']")].find((b) => b.dataset.session === id)
        ?.closest(".thread-card")
        ?.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 300, clientY: 300, detail: 1 }));
    }, sid);
    await waitFor(page, () => page.evaluate(() => !!document.querySelector("#threadContextMenu")), "context menu", 10000);
  };
  const archiveViaUi = async (sid) => {
    await rightClickCard(sid);
    await page.evaluate(() => {
      [...document.querySelectorAll("#threadContextMenu [role='menuitem']")].find((b) => /archive thread/i.test(b.textContent || ""))?.click();
    });
    await waitFor(page, () => page.evaluate(() => /archive thread/i.test(document.querySelector("#modal[open]")?.textContent || "")), "archive confirm", 10000);
    await page.locator("#modal button").filter({ hasText: /^Archive$/ }).first().click();
    await waitFor(page, async () => !(await railHas(sid)), "rail drop", 20000);
  };
  const openArchiveModal = async () => {
    // The Archived Threads entry moved off the gear menu into the Settings
    // modal's Advanced tab ("Power surfaces" group) when Settings gained its
    // Basic/Advanced tabs — reach it through the live affordance chain.
    await page.evaluate(() => document.querySelector(".sidebar-settings-trigger")?.click());
    await waitFor(page, () => page.evaluate(() => !!document.querySelector('[data-menu-item][data-action="settings"]')), "settings menu", 10000);
    await page.evaluate(() => document.querySelector('[data-menu-item][data-action="settings"]')?.click());
    await waitFor(page, () => page.evaluate(() => !!document.querySelector('[data-action="settings-tab"][data-tab="advanced"]')), "settings modal", 10000);
    await page.evaluate(() => document.querySelector('[data-action="settings-tab"][data-tab="advanced"]')?.click());
    await waitFor(page, () => page.evaluate(() => !!document.querySelector('[data-action="show-archive"]')), "advanced tab", 10000);
    await page.evaluate(() => document.querySelector('[data-action="show-archive"]')?.click());
    await waitFor(page, () => page.evaluate(() => document.querySelector("#modal[open] .archive-list") !== null), "archive modal", 15000);
  };
  const toasts = () =>
    page.evaluate(() => [...document.querySelectorAll("[class*=toast]")].map((t) => t.textContent.replace(/\s+/g, " ").trim()));

  const seeds = [];
  let sidA = null;
  let sidB = null;
  try {
    await page.addInitScript((token) => {
      localStorage.setItem("oxagent.gatewayToken", token);
      localStorage.removeItem("oxagent.selectedSession");
    }, TOKEN);
    await page.goto(HARNESS, { waitUntil: "domcontentloaded" });
    await page.waitForTimeout(1500);
    await page.waitForSelector("[data-action='select-session']", { timeout: 10000 });

    // ── 1. Archive via the UI: rail drops, server lists flip, toast offers Undo.
    sidA = await create("archive-walk-A");
    seeds.push(sidA);
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForTimeout(1500);
    await archiveViaUi(sidA);
    let l = await lists();
    const t1 = await toasts();
    check("archive via UI drops the rail row", !(await railHas(sidA)));
    check("archive moves the session server-side (archived list gains, active list loses)",
      l.archived.has(sidA) && !l.active.has(sidA));
    check("archive toast offers an Undo affordance", t1.some((x) => /thread archived/i.test(x) && /undo/i.test(x)), JSON.stringify(t1.slice(-2)));

    // ── 2. Toast Undo reverses the archive.
    await page.evaluate(() => {
      [...document.querySelectorAll("[class*=toast] button")].find((b) => /undo/i.test(b.textContent || ""))?.click();
    });
    await waitFor(page, async () => railHas(sidA), "undo restores the rail row", 15000);
    l = await lists();
    check("toast Undo reappears the thread in the rail", await railHas(sidA));
    check("toast Undo reverses the server state (archived drops, active regains)",
      !l.archived.has(sidA) && l.active.has(sidA));

    // ── 3. Re-archive via UI; seed past the >5 threshold so the filter renders.
    await archiveViaUi(sidA);
    sidB = await create("archive-walk-B");
    seeds.push(sidB);
    await gateway(`/api/v1/sessions/${sidB}/archive`, { method: "POST", body: "{}" });
    for (let i = 1; i <= 5; i++) {
      const s = await create(`archive-walk-seed-${i}`);
      seeds.push(s);
      await gateway(`/api/v1/sessions/${s}/archive`, { method: "POST", body: "{}" });
    }
    l = await lists();
    check("seeded archive exceeds the >5 filter threshold", l.archived.size >= 7, `archived=${l.archived.size}`);

    // ── 4. Archive modal: rows match the server archived set; the row carries
    //       Restore + Open; the filter input renders above the threshold.
    await openArchiveModal();
    const modalState = await page.evaluate((id) => ({
      rows: [...document.querySelectorAll('#modal[open] [data-context="archived-thread"]')].map((r) => r.dataset.session),
      filterInput: !!document.querySelector('#modal [data-input="archive-search"]'),
      rowButtons: [...document.querySelectorAll(`#modal[open] [data-context="archived-thread"][data-session="${id}"] button`)].map((b) => b.textContent.trim()),
    }), sidA);
    const srvArchivedCount = (await lists()).archived.size;
    check("archive modal lists every archived session", modalState.rows.length === srvArchivedCount, `modal=${modalState.rows.length} server=${srvArchivedCount}`);
    check("filter input renders above the >5 threshold", modalState.filterInput === true);
    check("archived row carries Restore + Open", modalState.rowButtons.includes("Restore") && modalState.rowButtons.includes("Open"), JSON.stringify(modalState.rowButtons));

    // ── 5. Filter narrows by title fragment; clearing restores.
    await page.locator('#modal [data-input="archive-search"]').fill("archive-walk-A");
    await waitFor(page, async () => (await page.evaluate(() => [...document.querySelectorAll('#modal[open] [data-context="archived-thread"]')].map((r) => r.dataset.session))).join(",") === sidA, "filter narrows to A");
    check("filter narrows the modal to the matching archived row", true);
    await page.locator('#modal [data-input="archive-search"]').fill("");
    await waitFor(page, async () => (await page.evaluate(() => document.querySelectorAll('#modal[open] [data-context="archived-thread"]').length)) === srvArchivedCount, "filter cleared");
    check("clearing the filter restores every row", true);

    // ── 6. Restore: row vanishes in place (modal stays open), thread reappears
    //       in the rail, server lists flip back.
    await page.evaluate((id) => {
      [...document.querySelectorAll('#modal[open] [data-context="archived-thread"]')].find((r) => r.dataset.session === id)
        ?.querySelector('[data-action="unarchive-session"]')?.click();
    }, sidA);
    await waitFor(page, async () => !(await modalRow(sidA)), "restored row leaves the modal", 20000);
    const modalStillOpen = await page.evaluate(() => document.querySelector("#modal[open] .archive-list") !== null);
    check("restore removes the row in place (modal stays open)", modalStillOpen);
    await page.evaluate(() => [...document.querySelectorAll("#modal button")].find((b) => b.dataset.action === "close-modal")?.click());
    await waitFor(page, () => page.evaluate(() => document.querySelector("#modal[open]") === null), "modal closed", 10000);
    l = await lists();
    check("restore reappears the thread in the rail", await railHas(sidA));
    check("restore flips the server state back (archived drops, active regains)",
      !l.archived.has(sidA) && l.active.has(sidA));

    // ── 7. Open: unarchive + select straight into chat.
    await openArchiveModal();
    await page.evaluate((id) => {
      [...document.querySelectorAll('#modal[open] [data-context="archived-thread"]')].find((r) => r.dataset.session === id)
        ?.querySelector('[data-action="select-archived-session"]')?.click();
    }, sidB);
    await waitFor(page, () => page.evaluate(() => document.querySelector("#modal[open]") === null), "Open closes the modal", 15000);
    await waitFor(page, async () => railHas(sidB), "Open restores the rail row", 15000);
    const openState = await page.evaluate(() => ({
      composer: !!document.querySelector('textarea[data-input="draft"]'),
      selected: localStorage.getItem("oxagent.selectedSession"),
    }));
    l = await lists();
    check("Open selects the thread (composer live, persisted selection)", openState.composer && openState.selected === sidB);
    check("Open unarchives server-side (archived drops, active regains, rail row back)",
      !l.archived.has(sidB) && l.active.has(sidB) && (await railHas(sidB)));
  } finally {
    for (const sid of seeds) await gateway(`/api/v1/sessions/${sid}`, { method: "DELETE" }).catch(() => {});
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "archive-affordance", checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
  console.log("LIVE VALIDATION PASSED");
};

main().catch((err) => {
  console.error("archive-affordance drill failed:", err.message);
  process.exit(1);
});
