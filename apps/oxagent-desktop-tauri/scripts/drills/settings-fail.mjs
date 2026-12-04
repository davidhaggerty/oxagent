#!/usr/bin/env node
// Drill: session-settings load failure (error/recovery lens).
//
// When the session-settings modal's supporting fetch (recovery-settings)
// fails, the app must not strand the user on a "Loading…" modal: the modal
// closes and an error toast names the failure. Re-opening retries (the
// modal re-fetches per open). The per-field settings GETs catch their own
// errors by design (nulls render as "no override") — only the supporting
// fetch failure exercises this path.
//
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL.

import { chromium } from "playwright-core";
import { launchApp, probeGateway } from "./lib.mjs";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};

const main = async () => {
  await probeGateway();
  const { browser, page } = await launchApp();
  try {
    await page.reload();
    await page.waitForSelector('[data-action="select-session"]', { timeout: 10000 });
    await page.evaluate(() => { document.querySelectorAll('[data-action="select-session"]')[0]?.click(); });
    await page.waitForTimeout(1200);

    // Force ONLY the supporting fetch to fail.
    await page.route("**/api/v1/recovery-settings", (route) =>
      route.fulfill({ status: 500, contentType: "application/json", body: '{"error":"boom"}' })
    );
    await page.click(".thread-card.active .thread-card-kebab [data-action='open-thread-menu']");
    await page.click("#threadContextMenu [data-action='session-settings']");
    await page.waitForTimeout(1500);

    const failed = await page.evaluate(() => ({
      modalOpen: Boolean(document.querySelector("#modal[open]")),
      toast: document.querySelector("#toastContainer .toast")?.textContent?.trim().replace(/\s+/g, " ").slice(0, 80) || null,
      dismissBtn: Boolean(document.querySelector("#toastContainer [data-dismiss-toast]")),
    }));
    check("modal closes on the load failure (no stuck Loading…)", !failed.modalOpen);
    check("error toast names the failure", Boolean(failed.toast?.includes("Couldn't load session settings") && failed.toast?.includes("boom")), failed.toast || "no toast");
    check("toast has a Dismiss control", failed.dismissBtn);

    // Dismiss the toast, drop the mock, re-open: the modal must load normally.
    if (failed.dismissBtn) {
      await page.evaluate(() => document.querySelector("#toastContainer [data-dismiss-toast]")?.click());
      await page.waitForTimeout(300);
      const gone = await page.evaluate(() => !document.querySelector("#toastContainer .toast"));
      check("toast Dismiss clears it", gone);
    }
    await page.unroute("**/api/v1/recovery-settings");
    await page.click(".thread-card.active .thread-card-kebab [data-action='open-thread-menu']");
    await page.click("#threadContextMenu [data-action='session-settings']");
    await page.waitForSelector('#modal[open] .settings-list', { timeout: 10000 });
    check("re-open retries and loads the modal", true);
  } finally {
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "settings-fail", checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
};

main().catch((err) => {
  console.error("settings-fail drill failed:", err.message);
  process.exit(1);
});
