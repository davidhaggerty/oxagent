#!/usr/bin/env node
// Drill: Settings → Advanced drill-down return stack (§6 WS-D, the "no way
// back" family). The three Power surfaces — Auto Routing (Auto Settings),
// Swarm Settings (Workers), Archived Threads — used to swap the app's
// single <dialog> with no return affordance, so reopening Settings landed on
// Basic and each retrace cost ~5 clicks. Each now opens as a drill-down over
// the still-open Settings dialog with a return control naming its destination;
// Back carries the unchanged close-modal action (the same funnel as ×, Esc, and
// a backdrop click) and lands on Settings with the Advanced tab still active.
//
// The hint-row leg (Auto/Swarm configured from the chat banner, no dialog open)
// has no layer to pop and renders no Back control; that branch is pinned in
// src/test/advanced-drill-return.test.js.
//
// Usage:
//   npm run drill:settings-drill-return
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL.

import { launchApp } from "./lib.mjs";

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
  // No throwaway session: this journey lives entirely in the Settings dialog,
  // whose Advanced tab holds the power surfaces.
  const { browser, page } = await launchApp(null);

  const modalState = () => page.evaluate(() => {
    const dialog = document.querySelector("#modal[open]");
    const advancedTab = dialog?.querySelector('[data-action="settings-tab"][data-tab="advanced"]');
    return {
      open: Boolean(dialog),
      title: dialog?.querySelector("#modalTitle")?.textContent?.trim() || "",
      back: dialog?.querySelector(".modal-back")?.textContent?.trim() || "",
      advancedActive: advancedTab?.getAttribute("aria-selected") === "true",
      hasAdvancedTab: Boolean(advancedTab),
    };
  });

  const openSettingsAdvanced = async () => {
    // The gear menu is the only entry to Settings; the Power surfaces live on
    // its Advanced tab.
    await page.evaluate(() => document.querySelector(".sidebar-settings-trigger")?.click());
    await waitFor(page, () => page.evaluate(() => !!document.querySelector('[data-menu-item][data-action="settings"]')), "the settings menu", 10000);
    await page.evaluate(() => document.querySelector('[data-menu-item][data-action="settings"]')?.click());
    await waitFor(page, () => page.evaluate(() => !!document.querySelector('[data-action="settings-tab"][data-tab="advanced"]')), "the settings modal", 10000);
    await page.evaluate(() => document.querySelector('[data-action="settings-tab"][data-tab="advanced"]')?.click());
  };

  const closeDialog = async () => {
    await page.evaluate(() => document.querySelector('#modal[open] [data-action="close-modal"]')?.click());
    await waitFor(page, () => page.evaluate(() => !document.querySelector("#modal[open]")), "the dialog to close", 10000);
  };

  const journeys = [
    { action: "auto-settings", label: "Auto Routing", title: "Auto Settings" },
    { action: "swarm-settings", label: "Swarm Settings", title: "Workers" },
    { action: "show-archive", label: "Archived Threads", title: "Archived Threads" },
  ];

  try {
    await waitFor(page, () => page.evaluate(() => !!document.querySelector(".sidebar-settings-trigger")), "the app shell", 30000);

    for (const journey of journeys) {
      await openSettingsAdvanced();
      await waitFor(page, () => page.evaluate((action) => !!document.querySelector(`#modal[open] [data-action="${action}"]`), journey.action), `the ${journey.label} button`, 10000);
      await page.evaluate((action) => document.querySelector(`#modal[open] [data-action="${action}"]`)?.click(), journey.action);
      await waitFor(page, async () => (await modalState()).back !== "", `the ${journey.label} return control`, 15000);

      const opened = await modalState();
      check(`${journey.label}: return control names the destination`, opened.back === "← Back to Settings", opened.back);
      check(`${journey.label}: the drill-down renders its own surface`, opened.title === journey.title, opened.title);
      check(`${journey.label}: the drill-down replaced the Settings modal`, !opened.hasAdvancedTab);

      // Recursive leg: a fix-link inside the surface drills into Providers and
      // returns HERE (the link carries `data-return` naming the surface it
      // lives in). Those links render only when the surface needs providers
      // configured, so the leg runs when the fixture exposes one.
      // The click below races the dialog's own re-patch: health-poll renders
      // re-run morphdom over the open modal, and a click that lands between
      // querySelector and dispatch hits a detached node — the Providers
      // surface never opens and the wait times out (observed as a flaky
      // Swarm-leg timeout). Let the surface settle first, the same rule the
      // popup-geometry drills apply before reading geometry.
      await sleep(300);
      const drilled = await page.evaluate((returnTo) => {
        const link = document.querySelector(`#modal[open] [data-action="providers"][data-return="${returnTo}"]`);
        if (!link) return false;
        link.click();
        return true;
      }, journey.action);
      if (drilled) {
        await waitFor(page, async () => (await modalState()).title !== journey.title, "the Providers surface", 15000);
        await page.evaluate(() => document.querySelector('#modal[open] [data-action="close-modal"]')?.click());
        const back = await modalState();
        check(`${journey.label}: Providers… returns to the surface it was opened from`, back.open && back.title === journey.title, JSON.stringify(back));
        check(`${journey.label}: the surface still owns its own return control`, back.back === "← Back to Settings", back.back);
        await page.evaluate(() => document.querySelector("#modal[open] .modal-back")?.click());
      } else {
        console.log(`· ${journey.label}: no in-modal Providers… link on this fixture (renders only when providers are missing)`);
        await page.evaluate(() => document.querySelector("#modal[open] .modal-back")?.click());
      }

      const returned = await modalState();
      check(`${journey.label}: Back returns to Settings (dialog stays open)`, returned.open && returned.title === "Settings", JSON.stringify(returned));
      check(`${journey.label}: the Advanced tab is still the active one`, returned.advancedActive && returned.hasAdvancedTab);
      check(`${journey.label}: the returned Settings surface carries no Back control`, returned.back === "");

      await closeDialog();
    }
  } finally {
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "settings-drill-return", checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
  console.log("LIVE VALIDATION PASSED");
};

main().catch((err) => {
  console.error("settings-drill-return drill failed:", err.message);
  process.exit(1);
});
