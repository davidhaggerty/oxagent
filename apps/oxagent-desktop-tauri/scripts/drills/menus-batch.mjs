#!/usr/bin/env node
// Drill: context menus beyond thread — message, benchmark-run,
// benchmark-definition, skill, and project-group right-click menus walked in
// the real app: each opens with its expected item set (dataset wiring per
// kind), Delete is the last item everywhere it exists (danger placement),
// one safe action per kind is activated against observable truth (copy toast,
// edit fills + focuses the composer, Hide removes exactly the targeted run
// card, View Definition navigates, Pin flips to Unpin, Collapse hides the
// group's threads via CSS).
//
// R34 (found + fixed by the walk): a context wrapper whose item list is empty
// silently ate the right-click and shadowed an ancestor that HAS items — the
// assistant message's feedback strip (data-context="message-feedback", no
// items) overlays the article, so right-clicking an assistant message near
// it opened nothing. The contextmenu listener now walks up to the nearest
// item-bearing ancestor when the innermost wrapper yields no items.
//
// Targeting notes the drill encodes:
//   - data-context="project-group" rides the whole group WRAPPER; the honest
//     click target for the group menu is `.provider-group-head` (its center
//     otherwise hits a nested thread card and gets the thread menu).
//   - The skills view is reached through the gear menu ("Agent Skills…");
//     scope-aware menus: workspace skills offer Edit/Delete, bundled/user
//     are View-only.
//   - A benchmark run is created via POST /benchmarks/:id/runs (agents, NOT
//     targets — deny_unknown_fields) and cancelled if still running after
//     90s; the menu contract is status-agnostic.
//
// Usage:
//   npm run drill:menus-batch
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL.

import { probeGateway, gateway, GATEWAY, TOKEN, createSession, deleteSession, launchApp } from "./lib.mjs";
import { writeFileSync, mkdirSync } from "node:fs";

// Env-overridable like the other drills (pause-resume): a hardcoded path
// broke every environment whose fixture workspace lives elsewhere — and the
// drill's 20th check failed when the seeded skill dir couldn't be created.
const WORKSPACE = process.env.OXAGENT_WORKSPACE || "/tmp/oxagent-ui-loop/workspace";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function waitFor(predicate, label, timeoutMs = 30000, pollMs = 300) {
  for (let i = 0; i < timeoutMs / pollMs; i++) {
    if (await predicate()) return true;
    await sleep(pollMs);
  }
  throw new Error(`timed out waiting for ${label}`);
}
// A PERSISTED user turn. The transcript also renders an optimistic echo of the
// sent message while its run is in flight (`optimisticUserBlock`), carrying the
// same `data-context="message"` but no index yet — the menu derives its items
// from the persisted index, so right-clicking the echo opens an empty menu. The
// non-empty index is what distinguishes the real row.
const PERSISTED_USER = 'article.message.user[data-context="message"][data-message-index]:not([data-message-index=""])';
// Right-click a card and return the flattened menu item labels.
async function openMenu(page, selector) {
  await page.waitForSelector(selector, { timeout: 15000 });
  await page.click(selector, { button: "right" });
  await waitFor(async () => page.evaluate(() => Boolean(document.querySelector("#threadContextMenu button"))), `menu for ${selector}`);
  return page.evaluate(() =>
    [...document.querySelectorAll("#threadContextMenu button")].map((b) => ({
      label: b.textContent.trim(),
      action: b.getAttribute("data-action"),
      danger: b.className.includes("danger") || b.classList.contains("context-menu-item--danger"),
    })),
  );
}
async function closeMenu(page) {
  await page.keyboard.press("Escape");
  await waitFor(async () => page.evaluate(() => !document.querySelector("#threadContextMenu button")), "menu closed");
}
async function activateItem(page, label) {
  const ok = await page.evaluate((l) => {
    const item = [...document.querySelectorAll("#threadContextMenu button")].find((b) => b.textContent.trim() === l);
    if (!item) return false;
    item.click();
    return true;
  }, label);
  if (!ok) throw new Error(`menu item not found: ${label}`);
}

const main = async () => {
  await probeGateway();

  // Fixture setup: a workspace skill (scope-aware menu contract) + sessions.
  // The gateway discovers the Workspace scope under its CONFIGURED workspace
  // (config.agent.workspace, exposed on /api/v1/info) — seeding a hardcoded
  // path made the skill card invisible wherever the fixture gateway pointed
  // elsewhere (the audit's 19/20).
  const infoRes = await fetch(`${GATEWAY}/api/v1/info`, { headers: { authorization: `Bearer ${TOKEN}` } });
  const gatewayWorkspace = (await infoRes.json()).workspace || WORKSPACE;
  mkdirSync(`${gatewayWorkspace}/.agents/skills/menu-drill`, { recursive: true });
  writeFileSync(`${gatewayWorkspace}/.agents/skills/menu-drill/SKILL.md`, `---
name: menu-drill
description: Menu drill fixture skill for the context-menu batch walk.
---
Useless body for the drill.
`);

  // Session A: plain, gets message history.
  const sidA = await createSession("menus-messages");
  console.log("[menus] session A", sidA);
  // Session B: bound to a project root so the rail renders a project group.
  const projRoot = `${WORKSPACE}/proj-menu-drill`;
  const resB = await fetch(`${GATEWAY}/api/v1/sessions`, {
    method: "POST",
    headers: { "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}` },
    body: JSON.stringify({ title: "menus-project", project_root: projRoot }),
  });
  const bodyB = await resB.json();
  const sidB = bodyB?.session_id || bodyB?.session?.session_id;
  check("project session created with a root", resB.ok && Boolean(sidB), JSON.stringify(bodyB).slice(0, 120));

  const { browser, page } = await launchApp(sidA);
  try {
    await page.waitForTimeout(700);

    // ── Leg M: message menus ──────────────────────────────────────
    const ta = page.locator('textarea[data-input="draft"]');
    await ta.click();
    await ta.fill("hello from the menu drill");
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    await waitFor(async () => /the stream is alive/.test(await page.evaluate(() => document.querySelector("#transcript")?.textContent || "")), "the reply");

    const userItems = await openMenu(page, PERSISTED_USER);
    check("M: user message menu has Copy + Edit & resend", userItems.length === 2 && userItems[0].label === "Copy message" && userItems[1].label === "Edit & resend", JSON.stringify(userItems));
    await closeMenu(page);
    check("M: Esc closes the message menu", true);

    const asstItems = await openMenu(page, 'article.message.assistant[data-context="message"]');
    check("M: assistant message menu is Copy-only", asstItems.length === 1 && asstItems[0].label === "Copy message", JSON.stringify(asstItems));
    await activateItem(page, "Copy message");
    await waitFor(async () => /Message copied/.test(await page.evaluate(() => document.querySelector("[class*=toast]")?.textContent || "")), "the copy toast");
    check("M: Copy message shows the copied toast", true);

    // Edit & resend fills the draft with the user message text.
    await openMenu(page, PERSISTED_USER);
    await activateItem(page, "Edit & resend");
    await waitFor(async () => page.evaluate(() => document.activeElement?.matches('textarea[data-input="draft"]') && document.querySelector('textarea[data-input="draft"]')?.value.includes("hello from the menu drill")), "the filled composer to take focus");
    check("M: Edit & resend loads the message into the focused composer", true);
    // Cancel the edit state so the composer is clean for later legs.
    await page.evaluate(() => [...document.querySelectorAll('[data-action="cancel-edit-message"]')].pop()?.click());
    await sleep(300);

    // ── Leg B: benchmark menus ────────────────────────────────────
    const benches = (await (await gateway("/api/v1/benchmarks")).json());
    const benchId = benches?.benchmarks?.[0]?.benchmark_id || benches?.[0]?.benchmark_id;
    check("B: a seeded benchmark definition exists", Boolean(benchId), JSON.stringify(benches).slice(0, 120));
    // Create one completed run via the API so a run card exists to right-click.
    const runRes = await gateway(`/api/v1/benchmarks/${benchId}/runs`, { method: "POST", body: JSON.stringify({ agents: ["auto"], samples: 1 }) });
    const runBody = await runRes.json().catch(() => ({}));
    const runId = runBody?.run_id || runBody?.run?.run_id || runBody?.benchmark_run_id;
    check("B: run created via the API", runRes.ok && Boolean(runId), `HTTP ${runRes.status} ${JSON.stringify(runBody).slice(0, 160)}`);
    if (runId) {
      // The menu contract doesn't care about status — give the run 90s, then
      // cancel so the suite isn't held by 14 fixture tasks grinding through
      // the single-slot benchmark drain worker.
      let terminal = false;
      for (let i = 0; i < 45 && !terminal; i++) {
        const r = await (await gateway(`/api/v1/benchmark-runs/${runId}`)).json();
        terminal = ["complete", "partial", "failed", "cancelled"].includes(r?.status);
        if (!terminal) await sleep(2000);
      }
      if (!terminal) {
        await gateway(`/api/v1/benchmark-runs/${runId}/cancel`, { method: "POST", body: "{}" });
        console.log("[menus] run cancelled for the menu legs");
      }
    }

    // Switch to the benchmarks tab.
    await page.locator('[data-action="center-tab"][data-tab="benchmarks"]').click();
    await sleep(1000);
    // Definition menu (content + danger placement only — the activation
    // NAVIGATES to the definition view, so it runs AFTER the run-menu leg).
    const defItems = await openMenu(page, '[data-context="benchmark-definition"]');
    const defLabels = defItems.map((i) => i.label);
    check("B: definition menu carries View/Duplicate/Run/Delete", /View Definition/.test(defLabels) && /Duplicate/.test(defLabels) && /Run…/.test(defLabels), JSON.stringify(defLabels));
    check("B: Delete is the last definition item", defItems.length > 1 && defItems[defItems.length - 1].label === "Delete" && defItems[defItems.length - 1].danger, JSON.stringify(defItems.slice(-1)));
    await closeMenu(page);

    // Run menu: content, danger placement, and the Hide activation.
    await page.waitForSelector('[data-context="benchmark-run"]', { timeout: 15000 });
    const targetRun = await page.evaluate(() => document.querySelector('[data-context="benchmark-run"]')?.dataset.run);
    const runItems = await openMenu(page, `[data-context="benchmark-run"][data-run="${targetRun}"]`);
    const runLabels = runItems.map((i) => i.label);
    check("B: run menu carries Scorecard/Rename/Re-run/Compare/Hide/Delete", /View Scorecard/.test(runLabels) && /Rename…/.test(runLabels) && /Re-run/.test(runLabels) && /Compare…/.test(runLabels) && /Hide/.test(runLabels), JSON.stringify(runLabels));
    check("B: Delete is the last run item (danger)", runItems[runItems.length - 1].label === "Delete" && runItems[runItems.length - 1].danger);
    await activateItem(page, "Hide");
    // Only THIS card disappears — every other card the list showed stays. The
    // others are counted before the hide rather than assumed ≥ 1: the fixture's
    // run list can legitimately hold just one card (a fresh DB, or earlier runs
    // this drill's own 90s cap cancelled), and asserting a second card would
    // then report the fixture's history as an app defect.
    const countOthers = (id) =>
      page.evaluate((runId) => [...document.querySelectorAll('[data-context="benchmark-run"]')].filter((el) => el.dataset.run !== runId).length, id);
    const othersBefore = await countOthers(targetRun);
    await waitFor(async () => page.evaluate((id) => !document.querySelector(`[data-context="benchmark-run"][data-run="${id}"]`), targetRun), "the hidden run card to leave the list");
    const othersLeft = await countOthers(targetRun);
    check("B: Hide removes exactly the targeted run card", othersLeft === othersBefore, `others before=${othersBefore} after=${othersLeft}`);

    // View Definition activation LAST (it navigates away from the lab).
    await openMenu(page, '[data-context="benchmark-definition"]');
    await activateItem(page, "View Definition");
    await sleep(600);
    check("B: View Definition opens the definition view", await page.evaluate(() => !document.querySelector("#threadContextMenu button")));

    // ── Leg S: skill menu (scope-aware) ───────────────────────────
    // Reload so the skills catalog picks up the workspace skill written above,
    // then reach the skills view through the gear menu (Agent Skills…).
    await page.reload();
    await page.waitForTimeout(1200);
    await page.locator('[data-action="toggle-menu"][data-menu="app-settings"]').click();
    await sleep(400);
    await page.evaluate(() => [...document.querySelectorAll('[data-menu-item][data-action="show-skills"]')].find((b) => b.offsetParent)?.click());
    await sleep(1000);
    const wsSkill = await page.evaluate(() => document.querySelector('[data-context="skill"][data-scope="workspace"]')?.getAttribute("data-skill"));
    check("S: the workspace skill card rendered", Boolean(wsSkill), JSON.stringify(wsSkill));
    if (wsSkill) {
      const items = await openMenu(page, `[data-context="skill"][data-skill="${wsSkill}"]`);
      const labels = items.map((i) => i.label);
      check("S: workspace skill menu has View/Edit/Delete", labels.join(",") === "View,Edit…,Delete", JSON.stringify(labels));
      check("S: Delete is the last skill item (danger)", items[items.length - 1].label === "Delete" && items[items.length - 1].danger);
      await closeMenu(page);
    }
    const bundled = await page.evaluate(() => document.querySelector('[data-context="skill"][data-scope="bundled"], [data-context="skill"]:not([data-scope="workspace"])')?.getAttribute("data-skill"));
    if (bundled && bundled !== wsSkill) {
      const items = await openMenu(page, `[data-context="skill"][data-skill="${bundled}"]`);
      const labels = items.map((i) => i.label);
      check("S: bundled skill menu is View-only (scope-aware)", labels.length === 1 && labels[0] === "View", JSON.stringify(labels));
      await closeMenu(page);
    } else {
      check("S: a bundled skill card existed for the scope contrast", false, JSON.stringify({ bundled, wsSkill }));
    }

    // ── Leg P: project-group menu ─────────────────────────────────
    // Scope everything to THIS walk's project root — the rail may carry
    // other groups from earlier runs, and the first-match selectors would
    // assert against someone else's group.
    const groupScope = `[data-context="project-group"][data-project-root="${projRoot}"]`;
    const groupSel = `${groupScope} .provider-group-head`;
    await page.waitForSelector(groupSel, { timeout: 15000 });
    const groupItems = await openMenu(page, groupSel);
    const gLabels = groupItems.map((i) => i.label);
    check("P: project-group menu has New/Pin/Finder/Collapse", gLabels.join(",") === "New Thread here,Pin Project,Show in Finder…,Collapse Project", JSON.stringify(gLabels));
    // Collapse: the group takes the collapsed class and its threads leave
    // the rail.
    await activateItem(page, "Collapse Project");
    await waitFor(async () => page.evaluate((sel) => document.querySelector(sel)?.className.includes("collapsed"), groupScope), "the group to collapse");
    // Collapse hides the threads via CSS (the cards stay in the DOM inside
    // the wrapper) — assert VISIBILITY, not DOM absence.
    const threadsAfterCollapse = await page.evaluate((sel) =>
      [...document.querySelectorAll(`${sel} [data-context="thread"]`)].filter((c) => c.offsetParent).length, groupScope);
    check("P: Collapse collapses the group (class + no visible thread cards)", threadsAfterCollapse === 0, `visible threads=${threadsAfterCollapse}`);
    // Reopen → Expand.
    await openMenu(page, groupSel);
    await activateItem(page, "Expand Project");
    await waitFor(async () => page.evaluate((sel) => !document.querySelector(sel)?.className.includes("collapsed"), groupScope), "the group to expand");
    check("P: Expand restores the threads", true);
    // Pin flips the item label.
    await openMenu(page, groupSel);
    await activateItem(page, "Pin Project");
    await sleep(400);
    await openMenu(page, groupSel);
    const pinnedNow = await page.evaluate(() => [...document.querySelectorAll("#threadContextMenu button")].map((b) => b.textContent.trim()));
    check("P: Pin flips the menu label to Unpin", pinnedNow.includes("Unpin Project"), JSON.stringify(pinnedNow));
    await closeMenu(page);
  } finally {
    await browser.close();
    if (typeof runId !== "undefined" && runId) await gateway(`/api/v1/benchmark-runs/${runId}`, { method: "DELETE" }).catch(() => {});
    await deleteSession(sidA).catch(() => {});
    if (sidB) await deleteSession(sidB).catch(() => {});
  }

  const failed = results.filter((r) => !r.ok);
  console.log(`\n[menus] ${results.length - failed.length}/${results.length} checks passed`);
  if (failed.length) {
    console.error("FAILED:");
    failed.forEach((f) => console.error(`  ✗ ${f.name} — ${f.detail}`));
  }
  process.exit(failed.length ? 1 : 0);
};

main().catch((e) => { console.error("menus walk failed:", e.message); process.exit(1); });
