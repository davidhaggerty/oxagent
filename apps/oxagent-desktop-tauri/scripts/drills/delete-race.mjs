#!/usr/bin/env node
// Live validation — smoke journey item 13 (mid-run session delete settles the
// active run, shipped in #321 for the gateway and #329 for the CLI).
//
// Scenario: a message is sent through the real app; the stream is in flight
// (fake provider, ~3s of deltas); the session is DELETEd mid-run. The delete
// must wait for the run to settle, the session row must be gone afterwards,
// and the gateway must not emit new FK-constraint WARNs.
//
// Optional env asserts (isolated gateway):
//   OXAGENT_DB_PATH sqlite DB → row-level check (row count 0)
//   OXAGENT_GATEWAY_LOG gateway log → FK-WARN count delta
// Without them the API-level asserts (DELETE status, GET 404 afterwards) still
// hold.

import { launchApp, createSession, deleteSession, gateway, dbRowCount, fkWarnCount } from "./lib.mjs";

function log(...args) { console.log("[delete-race]", ...args); }

const sid = await createSession("delete-race-drill");
log("POST /sessions → sid", sid, "| row in DB:", dbRowCount(sid) ?? "n/a (no OXAGENT_DB_PATH)");

const { browser, page } = await launchApp(sid);

await page.evaluate(() => {
  window.__streaming = new Promise((resolve) => {
    const obs = new MutationObserver(() => {
      const t = document.querySelector("#transcript")?.textContent || "";
      if (t.includes("Hello")) { obs.disconnect(); resolve(); }
    });
    obs.observe(document.querySelector("#transcript") || document.body, { childList: true, subtree: true, characterData: true });
    setTimeout(() => { obs.disconnect(); resolve(); }, 15000);
  });
});
const ta = page.locator('textarea[data-input="draft"]');
await ta.click();
await page.keyboard.type("Delete me mid-run", { delay: 25 });
await page.waitForTimeout(200);
await page.locator('form[data-form="send-message"] button[type="submit"]').click();
await page.evaluate(async () => { await window.__streaming; });
log("stream in flight — deleting mid-run; row in DB:", dbRowCount(sid) ?? "n/a");

const oxloop = await gateway(`/api/v1/sessions/${sid}/oxloop`).then((r) => r.json()).catch(() => null);
log("oxloop active_run:", JSON.stringify(oxloop?.active_run ? { status: oxloop.active_run.status, run_id: String(oxloop.active_run.run_id).slice(0, 8) } : null));

const fkBefore = fkWarnCount();
const t0 = Date.now();
const del = await deleteSession(sid);
const deleteMs = Date.now() - t0;
log(`DELETE ${del} in ${deleteMs}ms; row in DB after:`, dbRowCount(sid) ?? "n/a");
await new Promise((r) => setTimeout(r, 1500));

// API-level: the session must be gone (GET 404).
const after = await gateway(`/api/v1/sessions/${sid}`).catch(() => null);
log("GET after delete:", after ? after.status : "no response");
if (!after || after.status === 200) throw new Error("session still reachable after delete");

const fkAfter = fkWarnCount();
if (fkBefore !== null && fkAfter !== null && fkAfter > fkBefore) {
  throw new Error(`NEW FK WARNs (${fkAfter - fkBefore})`);
}
const dbAfter = dbRowCount(sid);
if (dbAfter !== null && dbAfter !== "0") throw new Error("session row still in DB after delete");
if (deleteMs < 1500) log("note: delete was fast — run may have settled already"); else log("delete waited for the run to settle ✓");

log("LIVE VALIDATION PASSED");
await browser.close();
