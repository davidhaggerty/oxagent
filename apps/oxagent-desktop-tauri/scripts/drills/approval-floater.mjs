#!/usr/bin/env node
// Live audit of the command-approval floater (#324, smoke journey item 14):
// the interactive Approve/Deny card renders only mid-run under a pending
// approval, so the committed axe matrix (provider-less) never sees it. The
// fake provider returns a `write` tool call when the prompt contains
// "approval"; with the prompt approval policy, the agent loop opens a pending
// approval and the desktop renders the floater. Audits it with axe, then
// denies to unblock and cleans up.
//
// This is the drill-only live-run surface: it needs the fake provider, so it
// can't join scripts/axe-audit.mjs's static matrix — the drill IS the gate.

import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import { launchApp, createSession, deleteSession } from "./lib.mjs";

const AXE = readFileSync(join(dirname(fileURLToPath(import.meta.url)), "../../node_modules/axe-core/axe.min.js"), "utf8");
const log = (...a) => console.log("[approval-floater]", ...a);

const sid = await createSession("approval-floater-drill");
const { browser, page } = await launchApp(sid);

const ta = page.locator('textarea[data-input="draft"]');
await ta.click();
await page.keyboard.type("approval drill please", { delay: 25 });
await page.waitForTimeout(200);
await page.locator('form[data-form="send-message"] button[type="submit"]').click();

// The floater appears when the pending approval lands.
await page.waitForSelector('[data-action="approve-oxloop"], .approval-floater, [data-action="deny-oxloop"]', { timeout: 20000 }).catch(() => {});
await page.waitForTimeout(1500);
const floater = await page.evaluate(() => {
  const el = document.querySelector('[data-action="approve-oxloop"], .approval-floater, [data-action="deny-oxloop"]');
  return el ? { html: el.closest(".approval-floater, [class*=approval]")?.className || el.className, text: el.closest(".approval-floater, [class*=approval]")?.textContent?.slice(0, 160) } : null;
});
log("floater:", JSON.stringify(floater));
if (!floater) {
  const body = await page.evaluate(() => document.body.textContent.slice(0, 300));
  log("no floater; body:", body);
  log("cleanup DELETE", await deleteSession(sid));
  await browser.close();
  process.exit(1);
}

await page.addScriptTag({ content: AXE });
const res = await page.evaluate(async () => {
  const r = await axe.run(document, { resultTypes: ["violations"] });
  return r.violations.map((v) => ({ id: v.id, impact: v.impact, nodes: v.nodes.length, samples: v.nodes.slice(0, 3).map((n) => n.html.slice(0, 110)) }));
});
log("approval-floater surface violations:", JSON.stringify(res, null, 1));
if (res.length > 0) throw new Error(`approval-floater surface has ${res.length} axe violation(s)`);

// Deny to unblock, then cleanup.
await page.evaluate(() => {
  document.querySelector('[data-action="deny-oxloop"], [data-action="resolve-approval"]')?.click();
}).catch(() => {});
await page.waitForTimeout(1000);
log("cleanup DELETE", await deleteSession(sid));
await browser.close();

log("LIVE VALIDATION PASSED");
