#!/usr/bin/env node
// Axe measurement of the LIVE swarm banner — closes the
// Gap where the terminal swarm banner (with its finalize token
// rollup, "1.2M tok · 91% cache" / "cache n/a") was only rendered during a
// real swarm launch and therefore never measured by the audit matrix.
//
// Reuses the swarm-journey fixture arc (grup profile upsert → arm Swarm →
// git bootstrap → unattended policy → launch) to drive the real rendered
// app to the completed summary banner, then injects axe-core and measures
// the whole page — the banner, its rollup line, and everything around it.
//
// Requirements are the drills': gateway with the Local profile on the fake
// provider port, OXAGENT_GATEWAY_TOKEN / OXMARK_GATEWAY_TOKEN, chromium.

import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import { chromium } from "playwright-core";
import { launchApp, createSession, deleteSession, gateway } from "./lib.mjs";

const APP_ROOT = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const AXE_SOURCE = readFileSync(join(APP_ROOT, "node_modules", "axe-core", "axe.min.js"), "utf8");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function waitFor(page, predicate, label, timeoutMs = 30000) {
  for (let i = 0; i < timeoutMs / 250; i++) {
    if (await predicate()) return;
    await sleep(250);
  }
  const dump = await page.evaluate(() => document.body.textContent?.replace(/\s+/g, " ").slice(0, 400));
  throw new Error(`timed out waiting for ${label} — body: ${dump}`);
}

const main = async () => {
  const providerPort = process.env.OXAGENT_PROVIDER_PORT || "1234";
  const putRes = await gateway(`/api/v1/provider-config/providers/grug`, {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      name: "Grug",
      role: "small",
      base_url: `http://localhost:${providerPort}/v1`,
      model: "auto",
      provider_type: "local",
      api_mode: "chat_completions",
    }),
  });
  if (!putRes.ok) throw new Error(`grug profile upsert HTTP ${putRes.status}`);

  const sid = await createSession("axe-swarm-banner");
  const { browser, page } = await launchApp(sid);
  try {
    // Arm Swarm through the composer footer's Agents pill, bootstrap git, set
    // the unattended policy — the same operator steps the swarm-journey drill
    // drives (its blueprint).
await page.locator(".agents-pill > summary").click();
    // Grug is Off/On; a deliberate launch is the popover's quick action.
    await page.locator('.agents-pill [data-action="arm-swarm-launch"]').click();
    await waitFor(page, async () => (await page.locator(".swarm-hint--warning").count()) > 0, "the git hint");
    await page.locator('[data-action="git-bootstrap"]').click();
    await waitFor(page, async () => (await page.locator('#modal button:has-text("Initialize Git")').count()) > 0, "the Initialize Git confirm");
    await page.locator('#modal button:has-text("Initialize Git")').last().click();
    await waitFor(page, async () => (await page.locator(".swarm-launch-bar").count()) > 0, "the ready launch bar");
    await page.locator('[data-action="swarm-settings"]').first().click();
    await waitFor(page, async () => (await page.locator('#modal[open] [data-action="swarm-approval-policy"]').count()) > 0, "the Workers modal");
    await page.locator('#modal [data-action="swarm-approval-policy"]').selectOption("unattended");
    await page.locator('#modal button[type="submit"]').click();
    await waitFor(page, async () => (await page.locator("#modal[open]").count()) === 0, "the modal to close on Save");

    // Launch and wait for the terminal summary banner.
    await page.locator('textarea[data-input="draft"]').click();
    await page.locator('textarea[data-input="draft"]').fill("swarm please delegate the note task");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    await waitFor(page, async () => {
      const t = await page.evaluate(() => document.querySelector(".swarm-summary-title")?.textContent || "");
      return /Swarm completed/i.test(t);
    }, "the completed Swarm summary banner");

    // Measure: axe over the whole page — the banner, rollup line, wave, all.
    await page.addScriptTag({ content: AXE_SOURCE });
    const violations = await page.evaluate(async () => {
      const r = await axe.run(document, { resultTypes: ["violations"] });
      return r.violations.map((v) => ({
        id: v.id,
        impact: v.impact,
        help: v.help,
        nodes: v.nodes.slice(0, 3).map((n) => n.target.join(" ") + " :: " + (n.failureSummary || "").slice(0, 160)),
      }));
    });
    const bannerLive = await page.evaluate(() => !!document.querySelector(".swarm-banner.swarm-summary"));
    if (!bannerLive) violations.push({ id: "banner-liveness", impact: "serious", help: "the summary banner was not live at measurement time", nodes: [] });

    console.log(`axe-swarm-banner: ${violations.length} violation(s) on the live banner page`);
    for (const v of violations) {
      console.log(`  [${v.impact}] ${v.id} — ${v.help}`);
      for (const n of v.nodes) console.log(`     ${n}`);
    }
    if (violations.length) process.exit(1);
    console.log("PASS — the live swarm banner page is clean");
  } finally {
    try { await deleteSession(sid); } catch {}
    await browser.close();
  }
};

main().catch((e) => {
  console.error("axe-swarm-banner failed:", e.message);
  process.exit(1);
});
