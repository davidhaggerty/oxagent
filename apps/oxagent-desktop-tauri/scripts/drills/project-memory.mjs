#!/usr/bin/env node
// Drill: project-memory operator journey (workflow-coverage lens). The thread
// menu's "Project Memory…" editor walked end to end: empty state (disabled
// Clear), typing updates the char counter LIVE (R21 regression — the counter
// rendered once from the loaded draft, so the over-cap warning could never
// appear while Save truncates server-side), Save PUTs and the server truth
// round-trips, re-opening prefills, over-cap content saves truncated to
// exactly 8,192 (the documented cap), Clear confirms destructively and the
// server reads empty after.
//
// Usage:
//   npm run drill:project-memory
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL.

import { launchApp, createSession, deleteSession, gateway } from "./lib.mjs";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function waitFor(predicate, label, timeoutMs = 20000, pollMs = 250) {
  for (let i = 0; i < timeoutMs / pollMs; i++) {
    if (await predicate()) return true;
    await sleep(pollMs);
  }
  throw new Error(`timed out waiting for ${label}`);
}

const serverMemory = async (sid) => {
  const res = await gateway(`/api/v1/sessions/${sid}/memory`);
  if (!res.ok) throw new Error(`GET /memory HTTP ${res.status}`);
  return (await res.json()).content ?? "";
};

const main = async () => {
  const sid = await createSession("project-memory-validation");
  console.log("[project-memory] session", sid);
  const { browser, page } = await launchApp(sid);

  const openModal = async () => {
    await page.evaluate((id) => {
      [...document.querySelectorAll("[data-action='select-session']")].find((b) => b.dataset.session === id)
        ?.closest(".thread-card")
        ?.querySelector('[data-action="open-thread-menu"]')?.click();
    }, sid);
    await waitFor(() => page.evaluate(() => !!document.querySelector("#threadContextMenu")), "thread menu", 10000);
    // Project Memory lives in the thread menu's "More tools…" drill-down —
    // enter it, then click the drill-down modal's button (its handler opens
    // the memory surface, replacing the modal).
    await page.evaluate(() => {
      [...document.querySelectorAll("#threadContextMenu [role='menuitem']")].find((b) => /more tools/i.test(b.textContent || ""))?.click();
    });
    await waitFor(async () => (await page.locator('#modal[open] [data-action="project-memory"]').count()) > 0, "the More tools drill-down", 10000);
    await page.evaluate(() => document.querySelector('#modal [data-action="project-memory"]')?.click());
    await waitFor(async () => (await page.locator('#modal[open] form[data-form="memory"]').count()) > 0, "project-memory modal", 15000);
  };
  const save = async () => {
    await page.locator('#modal form[data-form="memory"] button[type="submit"]').click();
    await waitFor(() => page.evaluate(() => document.querySelector("#modal[open]") === null), "modal to close on Save", 15000);
    await sleep(400);
  };

  // 1. Empty state.
  await openModal();
  const ta = page.locator("textarea.memory-editor");
  check("empty editor opens with no content", (await ta.inputValue()) === "");
  check("Clear disabled with no memory", await page.locator('[data-action="clear-project-memory"]').isDisabled());
  check("cap note explains the save cap + brief slice",
    /8,192/.test(await page.locator(".memory-note").textContent()));

  // 2. Typing updates the counter LIVE (R21) — before any save round-trip.
  const note = "Always run `npm test` after frontend changes. Prefer uv for Python.";
  await ta.click();
  await ta.fill(note);
  await sleep(250);
  const counterText = (await page.locator(".memory-cap").textContent()).trim();
  check("counter tracks typing live", counterText.startsWith(`${note.length.toLocaleString()} chars`), counterText);
  check("no over-cap flag under the cap", !/over the/.test(counterText));

  // 3. Save → toast + server truth + close.
  await save();
  check("server stores the saved content", (await serverMemory(sid)) === note);
  check("save toast names the char count", await page.evaluate((n) =>
    (document.body.textContent || "").includes(`Project memory saved (${n} chars)`), note.length.toLocaleString()));

  // 4. Re-open prefills from the server.
  await openModal();
  check("re-open prefills the editor", (await ta.inputValue()) === note);

  // 5. Over-cap: live flag + documented truncation on save.
  await page.locator("textarea.memory-editor").fill("x".repeat(9000));
  await sleep(250);
  const overText = (await page.locator(".memory-cap").textContent()).trim();
  check("counter flags typing past the cap", overText.includes("9,000 chars") && overText.includes("over the 8,192 save cap"), overText);
  await save();
  check("server truncates over-cap saves to 8,192", (await serverMemory(sid)).length === 8192);

  // 6. Clear: destructive confirm → server empty → editor reflects it.
  await openModal();
  const clearBtn = page.locator('[data-action="clear-project-memory"]');
  check("Clear enabled with memory on disk", !(await clearBtn.isDisabled()));
  await clearBtn.click();
  await waitFor(() => page.evaluate(() => /clear project memory\?/i.test(document.querySelector("#modal[open]")?.textContent || "")), "clear confirm", 10000);
  check("confirm warns the removal is irreversible",
    /cannot be undone/i.test(await page.evaluate(() => document.querySelector("#modal[open]")?.textContent || "")));
  await page.locator('#modal button:has-text("Clear")').last().click();
  await sleep(1200);
  check("server memory empty after Clear", (await serverMemory(sid)) === "");
  check("editor re-renders cleared with Clear disabled",
    (await page.locator("textarea.memory-editor").inputValue()) === ""
    && await page.locator('[data-action="clear-project-memory"]').isDisabled());

  // 7. No error surfaces leaked.
  check("no drop card through the journey", await page.evaluate(() =>
    !/connection to the gateway dropped/i.test(document.body.textContent || "")));

  const failed = results.filter((r) => !r.ok);
  console.log(`{"drill":"project-memory","checks":${results.length},"failed":${failed.length}}`);
  await deleteSession(sid);
  await browser.close();
  if (failed.length) process.exit(1);
  console.log("LIVE VALIDATION PASSED");
};

main().catch((err) => { console.error(err); process.exit(1); });
