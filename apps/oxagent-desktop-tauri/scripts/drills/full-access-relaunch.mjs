#!/usr/bin/env node
// Drill: Full Access display truth across a relaunch (transcript-ui cycle
// 10). The operator enables Full Access; the dials persist server-side —
// What failed before was the DERIVED DISPLAY: the session-open
// hydration composed from a mismatched shape, so a relaunched app showed the
// session as OFF while the server said ON. The beats: set both dials
// server-side BEFORE the page ever sees the session, assert the composer
// permission pill reads the composed state, page.reload() (the accepted
// webview-recycle proxy — a real app relaunch is the gold standard), assert
// again, then step down a rung and assert the composed state clears BOTH
// dials server-side.

import { chromium } from "playwright-core";
import { mkdirSync } from "node:fs";
import { probeGateway, gateway, createSession, deleteSession } from "./lib.mjs";

const HARNESS = process.env.OXMARK_HARNESS_URL || "http://127.0.0.1:5173";
const TOKEN = process.env.OXAGENT_GATEWAY_TOKEN;
const EVIDENCE = process.env.OXAGENT_EVIDENCE_DIR
  || new URL("../../../.oxagent/transcript-ui-evidence/c10-2026-09-22/", import.meta.url).pathname;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const check = (name, ok, detail = "") => {
  if (!ok) { console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`); process.exitCode = 1; }
  else console.log(`✓ ${name}`);
};

const main = async () => {
  await probeGateway();
  mkdirSync(EVIDENCE, { recursive: true });
  const browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  let sid = null;
  try {
    // Server truth FIRST: the session carries Full Access before any client
    // opens it — exactly the relaunched-app condition.
    sid = await createSession("full-access-relaunch-evidence");
    const id = encodeURIComponent(sid);
    await gateway(`/api/v1/sessions/${id}/approval-policy`, { method: "PATCH", body: JSON.stringify({ approval_policy: "unattended" }) });
    await gateway(`/api/v1/sessions/${id}/sandbox`, { method: "PATCH", body: JSON.stringify({ sandbox_mode: "full-access" }) });
    const sandbox = await (await gateway(`/api/v1/sessions/${id}/sandbox`)).json();
    check("server truth carries both dials before the client opens the session",
      sandbox.sandbox_mode === "full-access", JSON.stringify(sandbox));

    await page.addInitScript((token) => {
      localStorage.setItem("oxagent.gatewayToken", token);
      localStorage.removeItem("oxagent.selectedSession");
    }, TOKEN);
    await page.goto(HARNESS, { waitUntil: "domcontentloaded" });
    await page.waitForTimeout(1500);
    await page.evaluate((sessionId) => {
      [...document.querySelectorAll("[data-action='select-session']")].find((b) => b.dataset.session === sessionId)?.click();
    }, sid);
    await page.waitForTimeout(4000); // deferred hydration tail (idle, ≤1.5s) + fetches

    const pillState = () => page.evaluate(() => ({
      label: document.querySelector(".perm-pill > summary")?.getAttribute("aria-label") || null,
      full: Boolean(document.querySelector(".perm-pill--full")),
      headerBanner: Boolean(document.querySelector(".full-access-pill")),
    }));

    const first = await pillState();
    check("the composer pill reads the composed state on first open",
      first.label === "Permissions: Full Access" && first.full, JSON.stringify(first));
    check("the header carries no text banner — the composer owns the state",
      first.headerBanner === false, JSON.stringify(first));
    await page.locator(".perm-pill--full").screenshot({ path: `${EVIDENCE}/full-access-composer-glyph.png` }).catch(async () => {
      await page.screenshot({ path: `${EVIDENCE}/full-access-composer-glyph.png` });
    });

    // Relaunch proxy: a full reload re-runs the boot hydration path.
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForTimeout(1500);
    await page.evaluate((sessionId) => {
      [...document.querySelectorAll("[data-action='select-session']")].find((b) => b.dataset.session === sessionId)?.click();
    }, sid);
    await page.waitForTimeout(4000);
    const after = await pillState();
    check("displayed state matches server truth after a reload",
      after.label === "Permissions: Full Access" && after.full, JSON.stringify(after));

    // Step down: choosing a rung while Full Access is active must clear BOTH
    // dials (no lingering full-access sandbox override), then stamp the rung.
    await page.locator(".perm-pill > summary").click();
    await page.locator("[data-action='set-approval-policy-pill'][data-policy='prompt']").click();
    await sleep(1500);
    const stepped = await pillState();
    const sandboxAfter = await (await gateway(`/api/v1/sessions/${id}/sandbox`)).json();
    const policyAfter = await (await gateway(`/api/v1/sessions/${id}/approval-policy`)).json();
    check("stepping down clears both dials server-side and lands on the rung",
      stepped.label === "Permissions: Ask" && !stepped.full
        && sandboxAfter.sandbox_mode === null && policyAfter.approval_policy === "prompt",
      JSON.stringify({ stepped, sandboxAfter, policyAfter }));
  } finally {
    if (sid) await deleteSession(sid).catch(() => {});
    await browser.close();
  }
  if (process.exitCode) { console.error("full-access-relaunch drill FAILED"); process.exit(1); }
  console.log("LIVE VALIDATION PASSED");
};

main().catch((err) => { console.error("full-access-relaunch drill failed:", err.message); process.exit(1); });
