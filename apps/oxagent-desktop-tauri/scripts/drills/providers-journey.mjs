#!/usr/bin/env node
// Drill: providers wizard journey (workflow-coverage lens). The provider/
// connection surface is the #655/#656 defect class's home ground — nested
// drill-downs losing their return layer, saves silently no-op'ing. This drill
// walks the core journey in the rendered app: Providers… → Add shared
// connection → model discovery (error + classified retry + success) → save →
// return layer → cleanup. Guards two live-found defects: the connection
// form's error Retry re-firing the PROVIDER discovery action (a dead button —
// the provider form isn't in the DOM), and drill-down return layers
// collapsing an EDIT view into the blank "Add Provider" form.
//
// Usage:
//   npm run drill:providers-journey
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXAGENT_PROVIDER_PORT (the live endpoint Detect Models probes — default
//      1234, the shared fake provider).

import { chromium } from "playwright-core";
import { launchApp, probeGateway, GATEWAY, TOKEN, PROVIDER_PORT } from "./lib.mjs";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const log = (...a) => console.log("[providers-journey]", ...a);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const api = (path, options = {}) =>
  fetch(`${GATEWAY}${path}`, { ...options, headers: { "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}`, ...(options.headers || {}) } });

const CONN_NAME = "Journey Drill Connection";
const DEAD_URL = "http://127.0.0.1:9/v1"; // nothing listens here
const LIVE_URL = `http://127.0.0.1:${PROVIDER_PORT}/v1`;

const openProvidersFromGear = async (page) => {
  await page.evaluate(() => document.querySelector('[data-action="toggle-menu"][data-menu="app-settings"]')?.click());
  await page.waitForTimeout(400);
  await page.evaluate(() => {
    [...document.querySelectorAll('[data-menu-item]')].find((b) =>
      /providers/i.test(b.innerText + (b.dataset.action || "")))?.click();
  });
  await page.waitForSelector("#modal[open]", { timeout: 10000 });
  await page.waitForTimeout(900);
};

async function cleanup() {
  const cfg = await (await api("/api/v1/provider-config")).json().catch(() => null);
  const conn = (cfg?.connections || []).find((c) => c.display_name === CONN_NAME || c.id === "journey-drill-connection");
  if (conn) {
    const res = await api(`/api/v1/provider-config/connections/${encodeURIComponent(conn.id)}`, { method: "DELETE" });
    log(`cleaned up connection ${conn.id}: HTTP ${res.status}`);
  }
}

const main = async () => {
  await probeGateway();
  await cleanup(); // a prior failed run may have left one behind

  const { browser, page } = await launchApp();
  try {
    // ── 1. Gear menu → Providers… opens the provider surface.
    await openProvidersFromGear(page);
    const entryTitle = await page.evaluate(() => document.querySelector("#modalTitle")?.innerText || "");
    check("Providers… opens the provider modal", Boolean(entryTitle), `title=${entryTitle}`);
    const hasConnectionEntry = await page.locator('[data-action="new-connection"]').count();
    check("Add shared connection affordance present", hasConnectionEntry > 0);

    // ── 2. Drill into the connection form.
    await page.locator('[data-action="new-connection"]').first().click();
    await page.waitForSelector('#modal input[name="base_url"]', { timeout: 10000 });
    const fields = await page.evaluate(() => ({
      name: !!document.querySelector('#modal input[name="display_name"]'),
      url: !!document.querySelector('#modal input[name="base_url"]'),
      key: !!document.querySelector('#modal input[name="api_key"]'),
    }));
    check("connection form renders its fields", fields.name && fields.url && fields.key, JSON.stringify(fields));

    // ── 3. Discovery error state against a dead endpoint.
    await page.locator('#modal input[name="base_url"]').fill(DEAD_URL);
    await page.locator('[data-action="discover-connection-models"]').first().click();
    await page.waitForFunction(
      () => /could not reach|error|cannot/i.test(document.querySelector("#connectionModelsLabel")?.innerText || ""),
      null, { timeout: 15000 }
    );
    const errState = await page.evaluate(() => ({
      label: document.querySelector("#connectionModelsLabel")?.innerText?.slice(0, 140) || "",
      retryAction: document.querySelector("#connectionModelsLabel [data-action]")?.dataset.action || null,
    }));
    check("dead endpoint yields a classified error", /could not reach|cannot/i.test(errState.label), errState.label);
    check("error Retry re-runs the CONNECTION discovery (not the provider action)",
      errState.retryAction === "discover-connection-models", `action=${errState.retryAction}`);

    // ── 4. The Retry itself must work: fix the URL, click the Retry button
    // (not Detect), and the label flips to the truthful success line. Post-
    // soak-F5, an endpoint that answers 200 with an unverified key reports
    // "Endpoint reachable (API key not verified)." — only a key-verifying
    // endpoint ever says "Connected". The old bare-/Connected\./ predicate
    // could never pass against the fake provider and masked the very
    // regression this drill guards.
    await page.locator('#modal input[name="base_url"]').fill(LIVE_URL);
    await page.locator('#connectionModelsLabel [data-action]').first().click();
    await page.waitForFunction(
      () => /^(connected|endpoint reachable)/i.test(document.querySelector("#connectionModelsLabel")?.innerText || ""),
      null, { timeout: 15000 }
    );
    const okLabel = await page.evaluate(() => document.querySelector("#connectionModelsLabel")?.innerText?.slice(0, 100) || "");
    check("Retry against the live endpoint reports success truthfully",
      /^(Connected|Endpoint reachable)/i.test(okLabel), okLabel);
    check("key claim is truthful (Connected ⇔ verified; unverified says reachable)",
      /connected/i.test(okLabel) ? /API key verified/i.test(okLabel) : !/API key verified/i.test(okLabel), okLabel);

    // ── 5. Save the connection: toast + return to the provider view.
    await page.locator('#modal input[name="display_name"]').fill(CONN_NAME);
    await page.locator("#modal button[type=submit]").filter({ hasText: /create connection/i }).first().click();
    await page.waitForTimeout(2000);
    const saved = await page.evaluate(() => ({
      toast: [...document.querySelectorAll("#toastContainer .toast")].map((t) => t.innerText).join(" | ").slice(0, 120),
      title: document.querySelector("#modalTitle")?.innerText || "",
      bodyHasConn: document.querySelector("#modalContent")?.innerText?.includes("Journey Drill Connection") || false,
    }));
    check("saving the connection toasts success", /saved/i.test(saved.toast), saved.toast);
    check("save returns to the provider view (not a blank Add form)", saved.title === entryTitle, `title=${saved.title} entry=${entryTitle}`);
    check("saved connection is listed in the provider surface", saved.bodyHasConn);

    // ── 6. The × return path restores the same view.
    await page.locator('[data-action="new-connection"]').first().click();
    await page.waitForSelector('#modal input[name="base_url"]', { timeout: 10000 });
    await page.locator('#modal [data-action="close-modal"]').first().click();
    await page.waitForTimeout(900);
    const backTitle = await page.evaluate(() => document.querySelector("#modalTitle")?.innerText || "");
    check("× from the connection form returns to the same provider view", backTitle === entryTitle, `title=${backTitle} entry=${entryTitle}`);

    // ── 7. Row-level truth + cleanup.
    const cfg = await (await api("/api/v1/provider-config")).json();
    const conn = (cfg.connections || []).find((c) => c.display_name === CONN_NAME);
    check("connection persisted at row level (provider-config)", Boolean(conn));
  } finally {
    await cleanup();
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "providers-journey", checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
  console.log("LIVE VALIDATION PASSED");
};

main().catch(async (err) => {
  console.error("providers-journey drill failed:", err.message);
  await cleanup();
  process.exit(1);
});
