#!/usr/bin/env node
// Drill: system-prompt presets + per-session override (workflow-coverage
// lens). The thread menu's "System Prompt…" modal walked end to end: the
// preset picker lists the durable catalog, picking a preset fills the
// textarea with the preset's BODY (R18 regression — the fill once read keys
// the API never sends and picking BLANKED the textarea; the unit fixture
// shaped `{prompt}` masked it), Save PATCHes the per-session override
// (server truth via GET /sessions/:id/system-prompt), re-opening pre-fills
// from the override, Clear removes it, "Empty + Save clears it" holds, and
// pick-then-close-without-Save persists nothing. Preset CRUD + preview are
// gateway/CLI surfaces — the desktop owns the picker + override cascade.
//
// Usage:
//   npm run drill:system-prompts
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
  const api = (path, options = {}) => gateway(path, options);
  const openModal = async (sid) => {
    await page.evaluate((id) => {
      [...document.querySelectorAll("[data-action='select-session']")].find((b) => b.dataset.session === id)
        ?.closest(".thread-card")
        ?.querySelector('[data-action="open-thread-menu"]')?.click();
    }, sid);
    await waitFor(page, () => page.evaluate(() => !!document.querySelector("#threadContextMenu")), "thread menu", 10000);
    await page.evaluate(() => {
      [...document.querySelectorAll("#threadContextMenu [role='menuitem']")].find((b) => /system prompt/i.test(b.textContent || ""))?.click();
    });
    await waitFor(page, () => page.evaluate(() => document.querySelector("#modal[open] form[data-form='system-prompt']") !== null), "system-prompt modal", 15000);
  };
  const pickFirstPreset = async () => {
    await page.evaluate(() => {
      const sel = document.querySelector('select[data-action="fill-system-prompt-preset"]');
      const opt = [...sel.options].find((o) => o.value);
      sel.value = opt.value;
      sel.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await sleep(300);
  };
  const saveOverride = async () => {
    await page.locator('#modal form[data-form="system-prompt"] button[type="submit"]').click();
    await waitFor(page, () => page.evaluate(() => document.querySelector("#modal[open]") === null), "the modal to close on Save", 15000);
  };
  const serverOverride = async (sid) =>
    (await (await api(`/api/v1/sessions/${sid}/system-prompt`)).json()).system_prompt ?? null;
  const panic = () =>
    page.evaluate(() => ({
      dropped: /connection to the gateway dropped/i.test(document.body.textContent || ""),
      error: document.querySelector(".error-banner")?.textContent?.slice(0, 80) || null,
    }));

  let sid = null;
  try {
    await page.addInitScript((token) => {
      localStorage.setItem("oxagent.gatewayToken", token);
      localStorage.removeItem("oxagent.selectedSession");
    }, TOKEN);
    await page.goto(HARNESS, { waitUntil: "domcontentloaded" });
    await page.waitForTimeout(1500);
    sid = (await (await api("/api/v1/sessions", { method: "POST", body: JSON.stringify({ title: "sysprompt-drill" }) })).json()).session_id;
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForTimeout(1500);
    await page.evaluate((id) => {
      [...document.querySelectorAll("[data-action='select-session']")].find((b) => b.dataset.session === id)?.click();
    }, sid);
    await page.waitForTimeout(800);

    // ── 1. Open: the modal lists the durable preset catalog.
    await openModal(sid);
    const catalog = await page.evaluate(() => {
      const sel = document.querySelector('select[data-action="fill-system-prompt-preset"]');
      return {
        options: sel ? [...sel.options].filter((o) => o.value).map((o) => o.value) : [],
        subtitle: document.querySelector("#modal")?.textContent.includes("wins over the agent's configured prompt"),
      };
    });
    check("modal opens with the preset picker listing the catalog", catalog.options.length >= 5 && catalog.subtitle,
      `options=${catalog.options.length}`);
    const presetsApi = (await (await api("/api/v1/system-prompts")).json()).prompts || [];
    check("picker options match the server catalog ids", JSON.stringify([...catalog.options].sort()) === JSON.stringify(presetsApi.map((p) => p.id).sort()),
      `ui=${catalog.options.length} api=${presetsApi.length}`);

    // ── 2. Pick fills the textarea with the preset's BODY (R18 regression).
    await pickFirstPreset();
    const picked = await page.evaluate(() => document.querySelector('textarea[name="system_prompt"]').value);
    const pickedApi = presetsApi.find((p) => presetsApi.some((q) => q.id === p.id));
    const firstPreset = presetsApi[0];
    check("picking a preset fills the textarea with its body (R18)", picked.length > 0 && picked === firstPreset.body.slice(0, picked.length) && picked.length === firstPreset.body.length,
      `textarea=${picked.length} chars, body=${firstPreset.body.length} chars`);

    // ── 3. Edit + Save → the override persists server-side.
    await page.evaluate(() => {
      const ta = document.querySelector('textarea[name="system_prompt"]');
      ta.value = `${ta.value}\nDRILL MARKER 42`;
    });
    await saveOverride();
    const saved = await serverOverride(sid);
    check("Save persists the per-session override (server truth)", saved !== null && saved.includes("DRILL MARKER 42"), `len=${saved?.length}`);

    // ── 4. Re-open: the textarea pre-fills from the override.
    await openModal(sid);
    const reopened = await page.evaluate(() => document.querySelector('textarea[name="system_prompt"]').value);
    check("re-opening pre-fills the textarea from the override", reopened.includes("DRILL MARKER 42"));

    // ── 5. Clear removes the override (the modal re-renders in place with an
    //       emptied textarea — it does not close).
    await page.evaluate(() => [...document.querySelectorAll("#modal button")].find((b) => b.textContent.trim() === "Clear")?.click());
    await waitFor(page, () => page.evaluate(() => document.querySelector('textarea[name="system_prompt"]')?.value === ""), "Clear to empty the textarea", 15000);
    await waitFor(page, async () => (await serverOverride(sid)) === null, "the server override to clear", 15000);
    check("Clear removes the override (server truth) and empties the textarea", (await serverOverride(sid)) === null);
    await page.evaluate(() => [...document.querySelectorAll("#modal button")].find((b) => b.dataset.action === "close-modal")?.click());
    await waitFor(page, () => page.evaluate(() => document.querySelector("#modal[open]") === null), "modal closed after Clear", 10000);

    // ── 6. "Empty + Save clears it": save a temp override, then save empty.
    await openModal(sid);
    await page.evaluate(() => { document.querySelector('textarea[name="system_prompt"]').value = "temp override"; });
    await saveOverride();
    check("a typed override saves", (await serverOverride(sid)) === "temp override");
    await openModal(sid);
    await page.evaluate(() => { document.querySelector('textarea[name="system_prompt"]').value = ""; });
    await saveOverride();
    check("empty + Save clears the override (subtitle contract)", (await serverOverride(sid)) === null);

    // ── 7. Pick-then-close-without-Save persists nothing.
    await openModal(sid);
    await pickFirstPreset();
    const filledLen = await page.evaluate(() => document.querySelector('textarea[name="system_prompt"]').value.length);
    await page.evaluate(() => [...document.querySelectorAll("#modal button")].find((b) => b.dataset.action === "close-modal")?.click());
    await waitFor(page, () => page.evaluate(() => document.querySelector("#modal[open]") === null), "close without saving", 10000);
    check("picking fills but never persists (close without Save)", filledLen > 0 && (await serverOverride(sid)) === null);

    const p = await panic();
    check("no error banner / drop card through the journey", !p.error && !p.dropped, p.error || "");
  } finally {
    if (sid) await api(`/api/v1/sessions/${sid}`, { method: "DELETE" }).catch(() => {});
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "system-prompts", checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
  console.log("LIVE VALIDATION PASSED");
};

main().catch((err) => {
  console.error("system-prompts drill failed:", err.message);
  process.exit(1);
});
