#!/usr/bin/env node
// Drill: skills management journey (workflow-coverage lens). The Agent Skills
// surface walked end to end in the real browser: entry through the Settings
// gear ("Agent Skills…"), the card grid with per-card enable/disable toggles
// (role=switch) + scope badges, the scope gate (bundled/user copies are
// toggle-only — no edit/delete kebab), the filter, creating a WORKSPACE skill
// (which unlocks the kebab), the View drill-down (markdown body) and its
// edit-return layer (#655/#656 contract: Cancel returns to the View, not the
// page), enable/disable round-trips verified against SERVER truth (GET
// /api/v1/skills), shadowed-copy rendering (a workspace copy of a user-scope
// skill greys the user card "shadowed by workspace"), kebab delete, the
// boot-time catalog-failure error state + Retry recovery, and the Back row
// restoring the origin tab.
//
// No product defect was found in the walk; the drill locks the journey.
//
// Usage:
//   npm run drill:skills-journey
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
  const catalog = async () => (await (await gateway("/api/v1/skills")).json()).skills || [];
  const serverSkill = async (name) => (await catalog()).find((s) => s.name === name) || null;
  const card = (name, scope) =>
    page.evaluate(({ name, scope }) => {
      const c = [...document.querySelectorAll('[data-context="skill"]')]
        .find((x) => x.dataset.skill === name && (!scope || x.dataset.scope === scope));
      if (!c) return null;
      const toggle = c.querySelector('[data-action="toggle-skill"]');
      return {
        scope: c.dataset.scope,
        badge: c.querySelector(".skill-scope")?.textContent.trim(),
        ariaChecked: toggle?.getAttribute("aria-checked") ?? null,
        toggleDisabled: toggle ? toggle.disabled : null,
        kebab: !!c.querySelector('[data-action="toggle-card-menu"]'),
        shadowed: c.className.includes("skill-card--shadowed"),
        view: !!c.querySelector('[data-action="show-skill"]'),
      };
    }, { name, scope });
  const openSkills = async () => {
    await page.evaluate(() => document.querySelector(".sidebar-settings-trigger")?.click());
    await waitFor(page, () => page.evaluate(() => !!document.querySelector('[data-menu-item][data-action="show-skills"]')), "settings menu", 10000);
    await page.evaluate(() => document.querySelector('[data-menu-item][data-action="show-skills"]')?.click());
    await waitFor(page, () => page.evaluate(() => /Agent Skills/.test(document.querySelector("#chatWorkspace")?.textContent || "")), "skills view");
  };
  const fillSkillForm = async ({ name, description, instructions }) => {
    await page.locator('#modal form[data-form="skill"] input[name="name"]').fill(name);
    await page.locator('#modal form[data-form="skill"] input[name="description"]').fill(description);
    await page.locator('#modal form[data-form="skill"] textarea[name="instructions"]').fill(instructions);
    await page.locator('#modal form[data-form="skill"] button[type="submit"]').click();
  };
  const modalClick = async (label) => {
    await page.evaluate((l) => {
      [...document.querySelectorAll("#modal button")].find((b) => b.textContent.trim() === l)?.click();
    }, label);
  };
  const modalButtonLabels = () =>
    page.evaluate(() => [...document.querySelectorAll("#modal button")].map((b) => b.textContent.trim()).filter(Boolean));

  try {
    await page.addInitScript((token) => {
      localStorage.setItem("oxagent.gatewayToken", token);
      localStorage.removeItem("oxagent.selectedSession");
    }, TOKEN);
    await page.goto(HARNESS, { waitUntil: "domcontentloaded" });
    await page.waitForTimeout(1500);

    // ── 1. Entry: Settings gear → "Agent Skills…".
    await openSkills();
    check("entry: gear menu opens the skills view", true);

    // ── 2. Browse: cards with toggles + scope badges; scope gate hides the
    //       kebab on bundled/user copies.
    await waitFor(page, async () => (await page.evaluate(() => document.querySelectorAll('[data-context="skill"]').length)) >= 3, "skill cards");
    const bundled = await card("code-review", "bundled");
    const user = await card("fetch-current-news", "user");
    check("bundled card: toggle on + Bundled badge + View, NO kebab (scope gate)",
      bundled?.ariaChecked === "true" && bundled?.badge === "Bundled" && bundled?.view && !bundled?.kebab, JSON.stringify(bundled));
    check("user card: toggle on + User badge + View, NO kebab (scope gate)",
      user?.ariaChecked === "true" && user?.badge === "User" && user?.view && !user?.kebab, JSON.stringify(user));

    // ── 3. Filter narrows the grid; clearing restores it.
    await page.locator('[data-input="skills-search"]').fill("git");
    await waitFor(page, async () => (await page.evaluate(() => [...document.querySelectorAll('[data-context="skill"]')].map((c) => c.dataset.skill))).join(",") === "git-hygiene", "filter to git-hygiene");
    check("filter narrows the grid to the matching skill", true);
    await page.locator('[data-input="skills-search"]').fill("");
    await waitFor(page, async () => (await page.evaluate(() => document.querySelectorAll('[data-context="skill"]').length)) >= 3, "filter cleared");
    check("clearing the filter restores the grid", true);

    // ── 4. Create a WORKSPACE skill (unlocks the kebab).
    await page.evaluate(() => document.querySelector('[data-action="new-skill"]')?.click());
    await waitFor(page, () => page.evaluate(() => document.querySelector('#modal[open] form[data-form="skill"]') !== null), "new-skill form");
    await fillSkillForm({ name: "ui-loop-walker", description: "Walk the UI loop journeys.", instructions: "# Walker\n\nStep the loop." });
    await waitFor(page, async () => (await card("ui-loop-walker", "workspace")) !== null, "created card");
    const created = await card("ui-loop-walker", "workspace");
    const createdSrv = await serverSkill("ui-loop-walker");
    check("created skill card: Workspace badge + kebab present", created?.badge === "Workspace" && created?.kebab, JSON.stringify(created));
    check("created skill exists server-side (workspace, enabled)", createdSrv?.scope === "workspace" && createdSrv?.enabled === true, JSON.stringify(createdSrv && { scope: createdSrv.scope, enabled: createdSrv.enabled }));

    // ── 5. View drill-down renders the markdown body.
    await page.evaluate(() => {
      [...document.querySelectorAll('[data-context="skill"]')].find((x) => x.dataset.skill === "ui-loop-walker")
        ?.querySelector('[data-action="show-skill"]')?.click();
    });
    await waitFor(page, () => page.evaluate(() => /Step the loop/.test(document.querySelector("#modal[open]")?.textContent || "")), "view modal body");
    const viewHead = await page.evaluate(() => document.querySelector("#modal h2")?.textContent);
    check("View drill-down: modal headed by the skill with its markdown body", viewHead === "ui-loop-walker", `head=${viewHead}`);

    // ── 6. Edit return layer: Edit → name readonly → Cancel returns to the
    //       View (the #655/#656 contract), Close dismisses.
    await modalClick("Edit");
    await waitFor(page, () => page.evaluate(() => /Edit Skill/.test(document.querySelector("#modal[open]")?.textContent || "")), "edit form");
    const nameReadonly = await page.evaluate(() => document.querySelector('#modal form[data-form="skill"] input[name="name"]')?.readOnly);
    check("Edit form locks the skill name", nameReadonly === true);
    await modalClick("Cancel");
    await waitFor(page, () => page.evaluate(() => /Step the loop/.test(document.querySelector("#modal[open]")?.textContent || "")), "return to View");
    check("Edit Cancel returns to the View modal (not the page)", true);
    await modalClick("Close");
    await waitFor(page, () => page.evaluate(() => document.querySelector("#modal[open]") === null), "modal closed");
    check("View Close dismisses the drill-down", true);

    // ── 7. Enable/disable round-trips, UI AND server truth.
    const toggleSkill = async (name, scope) => {
      await page.evaluate(({ name, scope }) => {
        [...document.querySelectorAll('[data-context="skill"]')]
          .find((x) => x.dataset.skill === name && x.dataset.scope === scope)
          ?.querySelector('[data-action="toggle-skill"]')?.click();
      }, { name, scope });
      await sleep(1200);
      return { ui: await card(name, scope), srv: (await serverSkill(name))?.enabled ?? null };
    };
    let t = await toggleSkill("ui-loop-walker", "workspace");
    check("workspace toggle OFF: switch flips + server enabled=false", t.ui?.ariaChecked === "false" && t.srv === false, JSON.stringify(t));
    t = await toggleSkill("ui-loop-walker", "workspace");
    check("workspace toggle ON: switch flips + server enabled=true", t.ui?.ariaChecked === "true" && t.srv === true, JSON.stringify(t));
    t = await toggleSkill("code-review", "bundled");
    check("bundled toggle OFF: switch flips + server enabled=false", t.ui?.ariaChecked === "false" && t.srv === false, JSON.stringify(t));
    t = await toggleSkill("code-review", "bundled");
    check("bundled toggle ON: switch flips + server enabled=true (restored)", t.ui?.ariaChecked === "true" && t.srv === true, JSON.stringify(t));

    // ── 8. Shadow leg: a workspace copy of the user-scope skill shadows it.
    await page.evaluate(() => document.querySelector('[data-action="new-skill"]')?.click());
    await waitFor(page, () => page.evaluate(() => document.querySelector('#modal[open] form[data-form="skill"]') !== null), "shadow form");
    await fillSkillForm({ name: "fetch-current-news", description: "Workspace shadow for the walk.", instructions: "# Shadow\n" });
    await waitFor(page, async () => (await card("fetch-current-news", "workspace")) !== null, "shadow card");
    const shadowedUser = await card("fetch-current-news", "user");
    check("shadowed copy: user card greys, badge notes the winner, toggle REPLACED by the note (no switch)",
      shadowedUser?.shadowed && /shadowed by workspace/.test(shadowedUser?.badge || "") && shadowedUser?.ariaChecked === null && shadowedUser?.toggleDisabled === null,
      JSON.stringify(shadowedUser));
    // Delete the shadow through its kebab.
    await page.evaluate(() => {
      [...document.querySelectorAll('[data-context="skill"]')]
        .find((c) => c.dataset.skill === "fetch-current-news" && c.dataset.scope === "workspace")
        ?.querySelector('[data-action="toggle-card-menu"]')?.click();
    });
    await waitFor(page, () => page.evaluate(() => !!document.querySelector(".card-menu")), "shadow kebab menu");
    await page.evaluate(() => [...document.querySelectorAll(".card-menu [role='menuitem']")].find((b) => b.textContent.trim() === "Delete")?.click());
    await waitFor(page, () => page.evaluate(() => /Delete skill\?/.test(document.querySelector("#modal[open]")?.textContent || "")), "shadow delete confirm");
    await modalClick("Delete");
    await waitFor(page, async () => (await card("fetch-current-news", "workspace")) === null, "shadow gone");
    const unshadowed = await card("fetch-current-news", "user");
    check("deleting the shadow restores the user card (unshadowed, toggle back)",
      unshadowed !== null && !unshadowed?.shadowed && unshadowed?.toggleDisabled === false, JSON.stringify(unshadowed));

    // ── 9. Kebab delete of the workspace skill: confirm → card + server gone.
    await page.evaluate(() => {
      [...document.querySelectorAll('[data-context="skill"]')]
        .find((c) => c.dataset.skill === "ui-loop-walker" && c.dataset.scope === "workspace")
        ?.querySelector('[data-action="toggle-card-menu"]')?.click();
    });
    await waitFor(page, () => page.evaluate(() => !!document.querySelector(".card-menu")), "kebab menu");
    const kebabItems = await page.evaluate(() => [...document.querySelectorAll(".card-menu [role='menuitem']")].map((b) => b.textContent.trim()));
    check("workspace kebab offers Edit… + Delete (scope gate inverse)", kebabItems.includes("Edit…") && kebabItems.includes("Delete"), JSON.stringify(kebabItems));
    await page.evaluate(() => [...document.querySelectorAll(".card-menu [role='menuitem']")].find((b) => b.textContent.trim() === "Delete")?.click());
    await waitFor(page, () => page.evaluate(() => /Delete skill\?/.test(document.querySelector("#modal[open]")?.textContent || "")), "delete confirm");
    await modalClick("Delete");
    await waitFor(page, async () => (await card("ui-loop-walker", "workspace")) === null, "deleted card");
    check("delete removes the card from the grid", true);
    await waitFor(page, async () => (await serverSkill("ui-loop-walker")) === null, "server delete", 15000);
    check("delete removes the package server-side", true);

    // ── 10. Back row restores the origin tab.
    const backLabel = await page.evaluate(() => document.querySelector('[data-action="back-to-chat"]')?.textContent.trim());
    await page.evaluate(() => document.querySelector('[data-action="back-to-chat"]')?.click());
    await waitFor(page, () => page.evaluate(() => !document.querySelector(".skill-grid") && !!document.querySelector('textarea[data-input="draft"]')), "back to chat");
    check(`back row returns to the origin tab (${backLabel})`, /Back to/.test(backLabel || ""));

    // ── 11. Boot-time catalog failure → error state + Retry recovery. The
    //        catalog loads in loadSupporting at boot, so intercept BEFORE nav.
    await page.route("**/__tauri_gateway/api/v1/skills**", (route) => {
      if (route.request().method() === "GET") route.fulfill({ status: 500, contentType: "application/json", body: JSON.stringify({ error: "sabotaged catalog" }) });
      else route.continue();
    });
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForTimeout(1800);
    await openSkills();
    await waitFor(page, () => page.evaluate(() => /Couldn't load the skill catalog/.test(document.querySelector("#chatWorkspace")?.textContent || "")), "catalog error state", 15000);
    const errState = await page.evaluate(() => ({
      detail: document.querySelector("#chatWorkspace .empty")?.textContent.includes("sabotaged catalog"),
      retry: !!document.querySelector('[data-action="retry-skills"]'),
    }));
    check("catalog failure renders the error state with detail + Retry", errState.detail && errState.retry, JSON.stringify(errState));
    await page.unroute("**/__tauri_gateway/api/v1/skills**");
    await page.evaluate(() => document.querySelector('[data-action="retry-skills"]')?.click());
    await waitFor(page, () => page.evaluate(() => !!document.querySelector(".skill-grid")), "retry recovery", 20000);
    const recovered = await page.evaluate(() => document.querySelectorAll('[data-context="skill"]').length);
    check("Retry refetches the catalog and recovers the grid", recovered >= 3, `cards=${recovered}`);
  } finally {
    await gateway("/api/v1/skills/ui-loop-walker", { method: "DELETE" }).catch(() => {});
    // Restore the walked bundled skill in case a toggle leg failed mid-way.
    await gateway("/api/v1/skills/code-review/enabled", { method: "PATCH", body: JSON.stringify({ enabled: true }) }).catch(() => {});
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "skills-journey", checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
  console.log("LIVE VALIDATION PASSED");
};

main().catch((err) => {
  console.error("skills-journey drill failed:", err.message);
  process.exit(1);
});
