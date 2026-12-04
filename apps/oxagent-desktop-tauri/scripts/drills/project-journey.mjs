#!/usr/bin/env node
// Drill: New Project journey (workflow-coverage lens).
//
// Walks the whole project-creation flow as a plain-language user:
//   1. rail "New Project…" opens the modal (create-new-folder default,
//      parent = the gateway workspace, submit disabled until valid);
//   2. invalid folder names (".", "..", slashes) are rejected with an
//      inline error and a disabled submit; a cleared field drops the error;
//   3. a valid name live-previews the resolved absolute path;
//   4. Create → the thread lands grouped under the project in the rail, the
//      folder exists on disk, the session's project_root matches, and the
//      chat header shows the project root;
//   5. the group header "+" and the right-click "New Thread here" both add
//      sibling threads to the SAME project; the pin toggles;
//   6. use-existing-folder mode: the browser harness has no native folder
//      picker — the vite shim serves localStorage["oxagent.pickProjectFolder"]
//      as the picker result (unset = user-cancelled null). A picked folder
//      binds WITHOUT creating anything.
//
// Fixture needs: gateway + fake provider (standard drill env). The drill
// creates throwaway sessions/folders under the fixture workspace and cleans
// them up on exit.
//
// Fails without the pick_project_folder shim (step 6's Choose… click throws
// `unshimmed command` and the path never lands).

import { launchApp, gateway, createSession, deleteSession, TOKEN, GATEWAY } from "./lib.mjs";
import { execSync } from "node:child_process";
import { existsSync, rmSync } from "node:fs";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function waitFor(predicate, label, timeoutMs = 15000) {
  for (let i = 0; i < timeoutMs / 250; i++) {
    if (await predicate()) return;
    await sleep(250);
  }
  throw new Error(`timed out waiting for ${label}`);
}

const railGroup = (page, label) =>
  page.locator(".provider-group", { hasText: label });

const main = async () => {
  const info = await (await gateway("/api/v1/info")).json();
  const ws = info.workspace;
  if (!ws) throw new Error("gateway /info carries no workspace — cannot resolve create-new parents");

  const projName = `proj-journey-${Date.now().toString(36)}`;
  const projPath = `${ws.replace(/\/+$/, "")}/${projName}`;
  const existingDir = `${ws.replace(/\/+$/, "")}/proj-journey-existing-${Date.now().toString(36)}`;
  execSync(`mkdir -p "${existingDir}"`);
  const existingLabel = existingDir.split("/").filter(Boolean).pop();

  const { browser, page } = await launchApp(null);
  const sids = [];
  try {
    await page.waitForSelector('[data-action="create-project"]', { timeout: 10000 });
    check("rail offers New Project…", true);

    // ── 1. Modal default state: create-new mode, workspace parent, gated submit.
    await page.locator('button[data-action="create-project"]').first().click();
    await page.waitForSelector("dialog", { timeout: 5000 });
    const dlg = page.locator("dialog");
    const defaults = {
      newChecked: await dlg.locator('input[value="new"]').isChecked(),
      parent: (await dlg.locator(".project-parent-row strong").textContent()).trim(),
      submitDisabled: await dlg.locator('button[type="submit"]').isDisabled(),
      hint: (await dlg.locator(".project-resolved-path").textContent()).trim(),
    };
    check("modal defaults to create-new under the gateway workspace, submit gated",
      defaults.newChecked && defaults.parent === ws && defaults.submitDisabled,
      JSON.stringify(defaults));

    // ── 2. Invalid folder names: inline error + disabled submit; clear drops it.
    const nameInput = dlg.locator('[data-input="project-new-name"]');
    for (const bad of [".", "..", "has/slash", "back\\slash"]) {
      await nameInput.fill(bad);
      await sleep(200);
      const err = await dlg.locator(".project-path-error").count();
      const disabled = await dlg.locator('button[type="submit"]').isDisabled();
      check(`invalid folder name "${bad}" rejected (error + gated submit)`, err === 1 && disabled,
        `error=${err} disabled=${disabled}`);
    }
    await nameInput.fill("");
    await sleep(200);
    check("clearing the field drops the stale error", (await dlg.locator(".project-path-error").count()) === 0);

    // ── 3. Live resolved-path preview.
    await nameInput.fill(projName);
    await sleep(200);
    const preview = (await dlg.locator(".project-resolved-path").textContent()).trim();
    check("live preview resolves the absolute path", preview === `Will create ${projPath}`, preview);
    check("submit enables on a valid name", !(await dlg.locator('button[type="submit"]').isDisabled()));

    // ── 4. Create → grouped thread + folder on disk + server truth.
    await dlg.locator('button[type="submit"]').click();
    await waitFor(async () => (await railGroup(page, projName).count()) === 1, "the project group in the rail");
    check("the new thread lands grouped under the project", (await railGroup(page, projName).locator(".thread-card").count()) === 1);
    check("the folder exists on disk", existsSync(projPath));
    const sessions = (await (await gateway("/api/v1/sessions")).json()).sessions || [];
    const bound = sessions.filter((s) => s.project_root === projPath);
    check("the session's project_root matches server-side", bound.length === 1, `matches=${bound.length}`);
    sids.push(...bound.map((s) => s.session_id));
    await waitFor(async () => /project_root|proj-journey/.test(
      await page.evaluate(() => document.querySelector("#chatWorkspace")?.textContent || "")), "the chat header to show the project root", 10000).catch(() => {});
    const headerText = await page.evaluate(() => document.querySelector("#chatWorkspace")?.textContent || "");
    check("the chat header names the project root", headerText.includes(projName), headerText.replace(/\s+/g, " ").slice(0, 120));

    // ── 5a. Group-header "+": a sibling thread in the same project.
    await railGroup(page, projName).locator('button[data-action="create-session-here"]').click();
    await waitFor(async () => (await railGroup(page, projName).locator(".thread-card").count()) === 2, "the sibling thread");
    check("group-header + adds a second thread to the same project", true);
    const sessions2 = (await (await gateway("/api/v1/sessions")).json()).sessions || [];
    sids.push(...sessions2.filter((s) => s.project_root === projPath && !sids.includes(s.session_id)).map((s) => s.session_id));

    // ── 5b. Pin toggles the group.
    const pin = railGroup(page, projName).locator('button[data-action="toggle-pinned-project"]');
    await pin.click();
    await sleep(400);
    const pressed = await railGroup(page, projName).locator('button[data-action="toggle-pinned-project"]').getAttribute("aria-pressed");
    check("pin toggles the project (aria-pressed)", pressed === "true", String(pressed));

    // ── 5c. Right-click → "New Thread here": a third thread in the project.
    await railGroup(page, projName).locator(".provider-group-head").click({ button: "right" });
    await waitFor(async () => (await page.locator('[data-menu-item]', { hasText: "New Thread here" }).count()) > 0, "the group context menu");
    await page.locator('[data-menu-item]', { hasText: "New Thread here" }).first().click();
    await waitFor(async () => (await railGroup(page, projName).locator(".thread-card").count()) === 3, "the third thread");
    check("right-click New Thread here adds a third thread to the project", true);
    const sessions3 = (await (await gateway("/api/v1/sessions")).json()).sessions || [];
    sids.push(...sessions3.filter((s) => s.project_root === projPath && !sids.includes(s.session_id)).map((s) => s.session_id));

    // ── 6. Existing-folder mode: shimmed picker binds an existing folder.
    await page.locator('button[data-action="create-project"]').first().click();
    await page.waitForSelector("dialog", { timeout: 5000 });
    await page.locator("dialog").locator('input[value="existing"]').check();
    await sleep(200);
    const dlg2 = page.locator("dialog");
    check("existing mode starts with no folder + gated submit",
      (await dlg2.locator('button[type="submit"]').isDisabled()) &&
      /no folder selected/i.test((await dlg2.locator(".project-resolved-path").textContent()).trim()));
    // The shim answers the picker with the localStorage override; unset →
    // null (user-cancelled). Set it, click Choose…, the path lands.
    await page.evaluate((dir) => localStorage.setItem("oxagent.pickProjectFolder", dir), existingDir);
    await dlg2.locator('button[data-action="project-pick-folder"]').click();
    await waitFor(async () => (await dlg2.locator(".project-resolved-path").textContent()).includes(existingDir), "the picked folder in the preview");
    const existingPreview = (await dlg2.locator(".project-resolved-path").textContent()).trim();
    check("the picker result lands in the resolved path (shim)", existingPreview === `Will use ${existingDir}`, existingPreview);
    check("existing mode says it will USE the folder, not create it", existingPreview.startsWith("Will use"), existingPreview);
    check("existing mode binds WITHOUT creating a folder (create_project_root=false hidden field)",
      (await dlg2.locator('input[name="create_project_root"]').getAttribute("value")) === "false");
    await dlg2.locator('button[type="submit"]').click();
    await waitFor(async () => (await railGroup(page, existingLabel).count()) === 1, "the existing-folder group in the rail");
    const sessions4 = (await (await gateway("/api/v1/sessions")).json()).sessions || [];
    const boundExisting = sessions4.filter((s) => s.project_root === existingDir);
    check("the existing-folder session binds to the picked path", boundExisting.length === 1, `matches=${boundExisting.length}`);
    sids.push(...boundExisting.map((s) => s.session_id));
  } finally {
    await browser.close();
    for (const sid of sids) await deleteSession(sid).catch(() => {});
    try { rmSync(projPath, { recursive: true, force: true }); } catch { /* best effort */ }
    try { rmSync(existingDir, { recursive: true, force: true }); } catch { /* best effort */ }
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "project-journey", checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
  console.log("LIVE VALIDATION PASSED");
};

main().catch((err) => {
  console.error("project-journey drill failed:", err.message);
  process.exit(1);
});
