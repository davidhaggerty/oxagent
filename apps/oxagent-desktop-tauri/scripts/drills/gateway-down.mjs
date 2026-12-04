#!/usr/bin/env node
// Drill: gateway-down boot surface (onboarding/error lens).
//
// Boots the real app against a proxy whose gateway target is DEAD (nothing
// listens) and asserts the error surface renders: the "Something went wrong"
// banner (role="alert") with Retry + Dismiss, and the footer "Disconnected"
// chip. This is the first-run shape a user hits when the bundled gateway
// cannot start (missing binary, foreign process on the port) — the Tauri
// shell's richer stderr message replaces the harness's "Request failed"
// string, but the surface contract is identical.
//
// Self-contained: spawns its own vite harness on a fresh port targeting a
// dead gateway port, then tears it down. No gateway is required — that's the
// point. Fails loudly when any assertion does not hold.

import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { chromium } from "playwright-core";

const DEAD_PORT = 18999; // nothing should ever listen here
const HARNESS_PORT = Number(process.env.OXMARK_HARNESS_PORT || 5176);
const ROOT = new URL("../../", import.meta.url).pathname;

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};

// Nothing must be listening on the dead port before we start.
const portFree = await fetch(`http://127.0.0.1:${DEAD_PORT}/health`)
  .then(() => false)
  .catch(() => true);
if (!portFree) {
  console.error(`port ${DEAD_PORT} is occupied — pick another DEAD_PORT`);
  process.exit(1);
}

// Spawn a dedicated harness whose proxy targets the dead port.
const vite = spawn(
  "npx",
  ["vite", "--host", "127.0.0.1", "--port", String(HARNESS_PORT), "--strictPort"],
  {
    cwd: ROOT,
    env: { ...process.env, OXAGENT_GATEWAY_URL: `http://127.0.0.1:${DEAD_PORT}` },
    stdio: ["ignore", "ignore", "pipe"],
  }
);
let viteErr = "";
vite.stderr.on("data", (d) => { viteErr += d; });

const waitForHarness = async () => {
  for (let i = 0; i < 40; i++) {
    const ok = await fetch(`http://127.0.0.1:${HARNESS_PORT}/`)
      .then((r) => r.status === 200)
      .catch(() => false);
    if (ok) return true;
    await new Promise((r) => setTimeout(r, 250));
  }
  return false;
};

let browser;
try {
  if (!(await waitForHarness())) {
    throw new Error(`vite harness did not come up on :${HARNESS_PORT}\n${viteErr.slice(-500)}`);
  }

  browser = await chromium.launch({ headless: !process.env.DISPLAY });
  const page = await browser.newPage();
  const pageErrors = [];
  page.on("pageerror", (e) => pageErrors.push(String(e).slice(0, 200)));
  await page.goto(`http://127.0.0.1:${HARNESS_PORT}/`, { waitUntil: "domcontentloaded" });

  // The boot fetch storm fails fast against a dead proxy; give it a beat.
  try {
    await page.waitForSelector(".error-banner", { timeout: 15000 });
  } catch {}

  const surface = await page.evaluate(() => ({
    banner: document.querySelector(".error-banner")?.textContent?.trim() || null,
    chip: document.querySelector(".conn-chip")?.textContent?.trim() || null,
    chipBad: document.querySelector(".conn-chip")?.classList.contains("bad") || false,
    chipRechecks: document.querySelector(".conn-chip")?.dataset.action === "recheck-connection",
    retry: Boolean(document.querySelector(".error-banner-retry")),
    dismiss: Boolean(document.querySelector('[data-action="dismiss-error"]')),
    alertRole: document.querySelector(".error-banner")?.getAttribute("role") || null,
  }));

  check("error banner renders on a dead gateway", Boolean(surface.banner?.includes("Something went wrong")), surface.banner?.slice(0, 80) || "no banner");
  check("banner is a live region (role=alert)", surface.alertRole === "alert");
  // #537 made the chip the retry affordance ("Disconnected · Recheck") — assert
  // the label prefix, the bad state, AND the recheck wiring (a plain "Disconnected"
  // text match went stale when the suffix landed; the wiring check is stronger
  // than the original assertion).
  check("footer shows the Disconnected chip", surface.chip?.startsWith("Disconnected") && surface.chipBad && surface.chipRechecks,
    `chip=${surface.chip} bad=${surface.chipBad} rechecks=${surface.chipRechecks}`);
  check("Retry button present", surface.retry);
  check("Dismiss button present", surface.dismiss);
  check("no page errors on the down boot", pageErrors.length === 0, pageErrors[0] || "");

  // Boot a second time. The first boot persists derived settings (theme,
  // density, uiScale — the stored-factor re-assert), so only the SECOND boot
  // clamps/applies real stored values: a module-init crash that fires only
  // when a stored value exists sails through a single-load drill. The reload
  // keeps this page's pageerror listener, so pageErrors accumulates both
  // boots' failures.
  await page.reload({ waitUntil: "domcontentloaded" });
  await page.waitForTimeout(1000);
  check("no page errors on the second boot", pageErrors.length === 0, pageErrors[0] || "");

  // Dismiss clears the banner (the chip stays until recovery). The second
  // boot re-rendered the page, so the affordance is re-queried rather than
  // reused from the first boot's snapshot.
  if (await page.$('[data-action="dismiss-error"]')) {
    await page.click('[data-action="dismiss-error"]');
    await page.waitForTimeout(200);
    const gone = await page.evaluate(() => !document.querySelector(".error-banner"));
    check("Dismiss clears the banner", gone);
  }
} finally {
  await browser?.close();
  vite.kill();
}

const failed = results.filter((r) => !r.ok);
console.log(JSON.stringify({ drill: "gateway-down", checks: results.length, failed: failed.length }));
if (failed.length) process.exit(1);
