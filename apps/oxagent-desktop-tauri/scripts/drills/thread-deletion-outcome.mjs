#!/usr/bin/env node
// Drill: thread-deletion outcome parity (workflow-coverage lens). A thread can
// be permanently deleted from THREE UI entry points — the rail card's ⋯ kebab
// ("Delete Thread"), the right-click context menu on a rail card ("Delete
// Thread"), and the archived-threads modal's right-click ("Delete Permanently",
// reached through the Settings gear → "Archived Threads…") — and all three must
// converge on the same outcome: a destructive confirm that literally names
// permanent deletion, a rail/archive refresh that drops the row, and — the
// check a naive "did it vanish" assert can't make (a fetch RESOLVES on a 404,
// so `!== null` is always true) — the gateway answering HTTP 404 for the
// deleted session afterward. No dangling reference to the deleted id may
// survive: the persisted selection must repoint (api.js applySessionsList's
// documented fallback), never hold the deleted id.
//
// The three entry points share one handler (actions/sessions.js delete-session),
// so this drill's real job is parity: deleting the SELECTED thread via the kebab
// must fall back cleanly; deleting from the archive modal must re-render the
// archive list in place. No product defect was found in the walk; the drill
// locks the full outcome so a future regression on any entry point fails loudly.
//
// Usage:
//   npm run drill:thread-deletion-outcome
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXAGENT_DB_PATH (row-count assert), OXAGENT_GATEWAY_LOG (FK-WARN delta).

import { chromium } from "playwright-core";
import { probeGateway, createSession, gateway, dbRowCount, fkWarnCount } from "./lib.mjs";

const HARNESS = process.env.OXMARK_HARNESS_URL || "http://127.0.0.1:5173";
const TOKEN = process.env.OXAGENT_GATEWAY_TOKEN || (() => { throw new Error("OXAGENT_GATEWAY_TOKEN is required — the gateway no longer has a default token. Derive an isolated config with scripts/make-isolated-config.sh and export OXAGENT_GATEWAY_TOKEN from its output."); })();

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function waitFor(predicate, label, timeoutMs = 30000, pollMs = 400) {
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
  const railHas = (sid) =>
    page.evaluate((id) => [...document.querySelectorAll("[data-action='select-session']")].some((b) => b.dataset.session === id), sid);
  const serverStatus = async (sid) => (await gateway(`/api/v1/sessions/${sid}`)).status;
  const selectThread = (sid) =>
    page.evaluate((id) => {
      [...document.querySelectorAll("[data-action='select-session']")].find((b) => b.dataset.session === id)?.click();
    }, sid);
  const openThreadMenu = (sid, kind) =>
    page.evaluate(({ id, kind }) => {
      const card = [...document.querySelectorAll("[data-action='select-session']")].find((b) => b.dataset.session === id)?.closest(".thread-card");
      const el = kind === "kebab" ? card?.querySelector('[data-action="open-thread-menu"]') : card;
      if (kind === "context") {
        el?.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 300, clientY: 300, detail: 1 }));
      } else {
        el?.click();
      }
    }, { id: sid, kind });
  const openArchivedRowMenu = (sid) =>
    page.evaluate((id) => {
      document.querySelector(`[data-context="archived-thread"][data-session="${id}"]`)
        ?.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 400, clientY: 200, detail: 1 }));
    }, sid);
  const clickMenuItem = (re) =>
    page.evaluate((re) => {
      [...document.querySelectorAll("#threadContextMenu [role='menuitem']")].find((b) => re.test(b.textContent || ""))?.click();
    }, re);
  const confirmClick = (label) => page.locator("#modal button").filter({ hasText: new RegExp(`^${label}$`) }).first().click();
  const toastState = () =>
    page.evaluate(() => [...document.querySelectorAll("[class*=toast]")].map((t) => t.textContent.replace(/\s+/g, " ").trim().slice(0, 60)));
  // Toasts are timed out client-side; a success toast can land a beat after the
  // trigger action's refresh (the archive path re-renders the list BEFORE it
  // pushes the toast). Poll instead of sampling once so the check isn't a race.
  const waitForToast = (re, timeoutMs = 8000) =>
    waitFor(async () => (await toastState()).some((t) => re.test(t)), `toast ${re}`, timeoutMs, 300);
  const panicState = () =>
    page.evaluate(() => ({
      dropped: /connection to the gateway dropped/i.test(document.body.textContent || ""),
      error: document.querySelector(".error-banner")?.textContent?.slice(0, 80) || null,
      transcript: !!document.querySelector("#transcript, .empty-transcript"),
    }));
  const menuText = () => page.evaluate(() =>
    [...document.querySelectorAll("#threadContextMenu [role='menuitem']")].map((b) => b.textContent.trim()));

  // Three throwaway sessions, one per entry point.
  const ases = {
    kebab: await createSession("del-outcome-kebab"),
    context: await createSession("del-outcome-context"),
    archive: await createSession("del-outcome-archive"),
  };
  const fkBefore = fkWarnCount();

  try {
    await page.addInitScript((token) => {
      localStorage.setItem("oxagent.gatewayToken", token);
      localStorage.removeItem("oxagent.selectedSession");
    }, TOKEN);
    await page.goto(HARNESS, { waitUntil: "domcontentloaded" });
    await page.waitForTimeout(1500);
    await page.waitForSelector("[data-action='select-session']", { timeout: 10000 });
    await page.waitForTimeout(600);

    // ── Entry point 1: rail kebab → Delete Thread, deleting the SELECTED thread.
    await selectThread(ases.kebab);
    await waitFor(async () => page.evaluate(() => /start a conversation/i.test(document.querySelector("#transcript, .empty-transcript")?.textContent || "")),
      "the kebab thread to load", 15000);
    check("selecting a thread loads its transcript", true);
    await openThreadMenu(ases.kebab, "kebab");
    await waitFor(async () => !!(await page.evaluate(() => document.querySelector("#threadContextMenu"))), "kebab menu to open", 10000);
    const kebabMenu = await menuText();
    check("kebab menu offers Delete Thread", kebabMenu.includes("Delete Thread"), JSON.stringify(kebabMenu));
    await clickMenuItem(/delete thread/i);
    await waitFor(async () => page.evaluate(() => document.querySelector("#modal[open] form[data-form='confirm']") !== null), "delete confirm dialog", 10000);
    const kebabConfirm = await page.evaluate(() => ({
      title: document.querySelector("#modalContent h2")?.textContent || "",
      body: document.querySelector("#modalContent")?.textContent || "",
    }));
    check("kebab delete confirm names permanent deletion", /delete thread/i.test(kebabConfirm.title) && /permanently deleted/i.test(kebabConfirm.body),
      kebabConfirm.body.replace(/\s+/g, " ").slice(0, 80));
    await confirmClick("Delete");
    await waitFor(async () => !(await railHas(ases.kebab)), "the rail to drop the kebab-deleted thread", 20000);
    await waitForToast(/thread deleted/i);
    check("kebab delete fires a success toast", true);
    check("kebab delete drops the row from the rail", true);
    await waitFor(async () => (await serverStatus(ases.kebab)) === 404, "the gateway to answer 404 after kebab delete", 15000);
    check("kebab delete removes the session server-side (GET → 404)", true);
    // Deleting the selected thread must not leave a dangling selection: the
    // persisted key either repoints to a live thread (applySessionsList's
    // documented fallback) or is empty — never the deleted id.
    const kbSel = await page.evaluate(() => localStorage.getItem("oxagent.selectedSession"));
    check("kebab delete repoints the persisted selection away from the deleted id", kbSel !== ases.kebab, `selection=${kbSel}`);
    const kbPanic = await panicState();
    check("kebab delete leaves a live transcript and no error / drop card", kbPanic.transcript && !kbPanic.error && !kbPanic.dropped, kbPanic.error || "");

    // ── Entry point 2: right-click context menu → Delete Thread (unselected).
    await openThreadMenu(ases.context, "context");
    await waitFor(async () => !!(await page.evaluate(() => document.querySelector("#threadContextMenu"))), "context menu to open", 10000);
    const ctxMenu = await menuText();
    check("right-click menu offers Delete Thread (same handler)", ctxMenu.includes("Delete Thread"), JSON.stringify(ctxMenu));
    await clickMenuItem(/delete thread/i);
    await waitFor(async () => page.evaluate(() => document.querySelector("#modal[open] form[data-form='confirm']") !== null), "context delete confirm dialog", 10000);
    await confirmClick("Delete");
    await waitFor(async () => !(await railHas(ases.context)), "the rail to drop the context-deleted thread", 20000);
    await waitForToast(/thread deleted/i);
    check("context-menu delete fires a success toast", true);
    check("context-menu delete drops the row from the rail", true);
    await waitFor(async () => (await serverStatus(ases.context)) === 404, "the gateway to answer 404 after context delete", 15000);
    check("context-menu delete removes the session server-side (GET → 404)", true);
    const ctxSel = await page.evaluate(() => localStorage.getItem("oxagent.selectedSession"));
    check("context delete never touches the remaining selection", ctxSel === ases.archive, `selection=${ctxSel}`);
    const ctxPanic = await panicState();
    check("context-menu delete leaves no error / drop card", !ctxPanic.error && !ctxPanic.dropped, ctxPanic.error || "");

    // ── Entry point 3: archive modal → right-click → Delete Permanently.
    await openThreadMenu(ases.archive, "context");
    await waitFor(async () => !!(await page.evaluate(() => document.querySelector("#threadContextMenu"))), "archive context menu", 10000);
    await clickMenuItem(/archive thread/i);
    await waitFor(async () => page.evaluate(() => /archive thread/i.test(document.querySelector("#modal[open]")?.textContent || "")), "archive confirm dialog", 10000);
    await confirmClick("Archive");
    await waitFor(async () => !(await railHas(ases.archive)), "the rail to drop the archived thread", 20000);
    await waitFor(async () => (await serverStatus(ases.archive)) === 200, "the archived thread to still exist server-side", 15000);
    check("archive hides the row from the rail but keeps the session (GET → 200)", true);

    // Open the archived-threads modal through Settings → Advanced (the gear
    // menu opens the Settings modal; "Archived Threads…" lives in the
    // Advanced tab's Power surfaces group).
    await page.evaluate(() => document.querySelector(".sidebar-settings-trigger")?.click());
    await waitFor(async () => !!(await page.evaluate(() => document.querySelector('[data-menu-item][data-action="settings"]'))), "the settings menu", 10000);
    await page.evaluate(() => document.querySelector('[data-menu-item][data-action="settings"]')?.click());
    await waitFor(async () => !!(await page.evaluate(() => document.querySelector('[data-action="settings-tab"][data-tab="advanced"]'))), "the settings modal", 10000);
    await page.evaluate(() => document.querySelector('[data-action="settings-tab"][data-tab="advanced"]')?.click());
    await waitFor(async () => !!(await page.evaluate(() => document.querySelector('[data-action="show-archive"]'))), "the advanced tab", 10000);
    await page.evaluate(() => document.querySelector('[data-action="show-archive"]')?.click());
    await waitFor(async () => page.evaluate(() => document.querySelector("#modal[open] .archive-list") !== null), "the archive modal", 15000);
    const archivedRow = await page.evaluate((id) => {
      const row = document.querySelector(`[data-context="archived-thread"][data-session="${id}"]`);
      return row ? { exists: true, inModal: !!row.closest("#modal") } : { exists: false };
    }, ases.archive);
    check("archived-threads modal lists the archived thread", archivedRow.exists && archivedRow.inModal, JSON.stringify(archivedRow));
    await openArchivedRowMenu(ases.archive);
    await waitFor(async () => !!(await page.evaluate(() => document.querySelector("#threadContextMenu"))), "archived-row context menu", 10000);
    const archMenu = await menuText();
    check("archived-row menu offers Delete Permanently", archMenu.includes("Delete Permanently"), JSON.stringify(archMenu));
    await clickMenuItem(/delete permanently/i);
    await waitFor(async () => page.evaluate(() => document.querySelector("#modal[open] form[data-form='confirm']") !== null), "permanent-delete confirm dialog", 10000);
    const permConfirm = await page.evaluate(() => document.querySelector("#modal[open]")?.textContent || "");
    check("permanent-delete confirm names permanent deletion", /permanently deleted/i.test(permConfirm), permConfirm.replace(/\s+/g, " ").slice(0, 80));
    await confirmClick("Delete");
    await waitFor(async () => page.evaluate((id) => !document.querySelector(`[data-context="archived-thread"][data-session="${id}"]`), ases.archive),
      "the archive modal to re-render without the deleted row", 20000);
    check("permanent delete re-renders the archive list in place (row gone)", true);
    await waitForToast(/thread deleted/i);
    check("permanent delete fires a success toast", true);
    await waitFor(async () => (await serverStatus(ases.archive)) === 404, "the gateway to answer 404 after permanent delete", 15000);
    check("permanent delete removes the session server-side (GET → 404)", true);
    const archPanic = await panicState();
    check("permanent delete leaves no error / drop card", !archPanic.error && !archPanic.dropped, archPanic.error || "");

    // ── Row-level + FK hygiene across all three deletes.
    for (const [entry, sid] of Object.entries(ases)) {
      const row = dbRowCount(sid);
      if (row !== null) check(`${entry} delete removes the sessions row from the DB`, row === "0", `row count ${row}`);
    }
    const fkAfter = fkWarnCount();
    if (fkBefore !== null && fkAfter !== null) {
      check("no new FOREIGN KEY constraint WARNs across the three deletes", fkAfter === fkBefore, `before=${fkBefore} after=${fkAfter}`);
    }
  } finally {
    for (const sid of Object.values(ases)) await gateway(`/api/v1/sessions/${sid}`, { method: "DELETE" }).catch(() => {});
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "thread-deletion-outcome", checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
  console.log("LIVE VALIDATION PASSED");
};

main().catch((err) => {
  console.error("thread-deletion-outcome drill failed:", err.message);
  process.exit(1);
});
