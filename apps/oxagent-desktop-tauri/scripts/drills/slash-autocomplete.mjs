#!/usr/bin/env node
// Drill: slash autocomplete → invoke (workflow-coverage lens). The composer's
// `/` listbox (body-level, patched per keystroke without a transcript
// re-render) walked end to end: open on bare `/`, ArrowUp/Down navigation,
// prefix filtering, R16's query-change highlight reset (a stale mid-list
// index completed a DIFFERENT command than the typed prefix — with
// side-effecting commands like `/clear` that misfires for real), Tab
// completion (command + trailing space), Esc dismissal, mouse completion,
// and a real invoke whose reply renders + persists in the transcript (the
// R13b fix made that verifiable).
//
// Usage:
//   npm run drill:slash-autocomplete
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL.

import { chromium } from "playwright-core";
import { probeGateway, GATEWAY, TOKEN, HARNESS } from "./lib.mjs";

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const api = (path, options = {}) =>
  fetch(`${GATEWAY}${path}`, { ...options, headers: { "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}`, ...(options.headers || {}) } });

const listBox = (page) => page.evaluate(() => {
  const lb = document.querySelector("#slashAutocomplete");
  if (!lb) return { open: false };
  const items = [...lb.querySelectorAll("[role='option']")];
  return {
    open: true,
    count: items.length,
    activeCommand: (items.find((el) => el.classList.contains("active")) || items[0])?.dataset?.slashCommand || null,
    commands: items.map((el) => el.dataset.slashCommand),
  };
});

const main = async () => {
  await probeGateway();

  const browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  await page.addInitScript((token) => {
    localStorage.setItem("oxagent.gatewayToken", token);
    localStorage.removeItem("oxagent.selectedSession");
  }, TOKEN);
  await page.goto(HARNESS, { waitUntil: "domcontentloaded" });
  await page.waitForTimeout(1800);

  const sid = await (await api("/api/v1/sessions", { method: "POST", body: JSON.stringify({ title: "slash-autocomplete-drill" }) })).json();
  try {
    await page.reload();
    await page.waitForSelector("[data-action='select-session']", { timeout: 10000 });
    await page.evaluate((id) => {
      const row = [...document.querySelectorAll("[data-action='select-session']")].find((b) => b.dataset.session === id);
      (row || document.querySelectorAll("[data-action='select-session']")[0])?.click();
    }, sid.session_id);
    await page.waitForTimeout(1500);

    const draft = page.locator('textarea[data-input="draft"]');

    // ── 1. Bare `/` opens the body-level listbox, first item active.
    await draft.focus();
    await draft.fill("/");
    await sleep(700);
    const open = await listBox(page);
    check("bare `/` opens the listbox with the catalog", open.open && open.count >= 8, JSON.stringify({ count: open.count }));
    check("the first item is highlighted on open", open.activeCommand === open.commands?.[0], `${open.activeCommand}`);

    // ── 2. Arrow navigation moves the highlight.
    await draft.press("ArrowDown");
    await draft.press("ArrowDown");
    await sleep(300);
    const down = await listBox(page);
    check("ArrowDown moves the highlight down", down.activeCommand === down.commands?.[2], `${down.activeCommand} (want ${down.commands?.[2]})`);
    await draft.press("ArrowUp");
    await sleep(300);
    const up = await listBox(page);
    check("ArrowUp moves the highlight back up", up.activeCommand === up.commands?.[1], `${up.activeCommand}`);

    // ── 3. Prefix filtering narrows the list.
    await draft.fill("/st");
    await sleep(500);
    const filtered = await listBox(page);
    check("typing a prefix filters the list", filtered.open && filtered.count === 2
      && ["/status", "/stats"].every((c) => filtered.commands.includes(c)), JSON.stringify(filtered.commands));

    // ── 4. R16: a changed query resets the highlight to the FIRST match —
    //      navigate mid-list, then keep typing: Tab must complete the
    //      command the prefix names, not the stale index's.
    await draft.fill("/");
    await sleep(500);
    await draft.press("ArrowDown"); // highlight index 1
    await sleep(200);
    await draft.fill("/st");
    await sleep(500);
    const reset = await listBox(page);
    check("a changed query resets the highlight to the first match", reset.activeCommand === "/status", `${reset.activeCommand}`);
    await draft.press("Tab");
    await sleep(400);
    const tabDraft = await draft.inputValue();
    check("Tab completes the command + trailing space and closes", tabDraft === "/status " && !(await listBox(page)).open, `"${tabDraft}"`);

    // ── 5. Esc dismisses without touching the draft.
    await draft.fill("/");
    await sleep(500);
    await draft.press("Escape");
    await sleep(400);
    const afterEsc = await listBox(page);
    check("Esc dismisses the listbox, draft untouched", !afterEsc.open && (await draft.inputValue()) === "/", `"${await draft.inputValue()}"`);

    // ── 6. Mouse completion from a reopened listbox.
    await draft.fill("/");
    await sleep(500);
    await page.evaluate(() => document.querySelector('[data-slash-command="/compact"]')?.click());
    await sleep(400);
    const clickDraft = await draft.inputValue();
    check("clicking an item completes it", clickDraft === "/compact", `"${clickDraft}"`);
    // Dismiss without invoking /compact — this drill must not mutate context.
    await draft.fill("");
    await sleep(200);

    // ── 7. Invoke end to end: the reply renders + persists (R13b).
    await draft.fill("/status");
    await sleep(500);
    await draft.press("Enter"); // completes (listbox open)
    await sleep(300);
    await draft.press("Escape"); // close any reopened listbox
    await sleep(200);
    await draft.press("Enter"); // now sends
    await sleep(4500);
    const invoke = await page.evaluate(() => ({
      userRow: (document.querySelector("#transcript")?.textContent || "").includes("/status"),
      reply: /session status/i.test(document.querySelector("#transcript")?.textContent || ""),
      dropped: /connection to the gateway dropped/i.test(document.body.textContent || ""),
    }));
    check("the command invokes: user row + reply in the transcript", invoke.userRow && invoke.reply, JSON.stringify(invoke));
    check("no dropped-connection card through the journey", !invoke.dropped);
  } finally {
    await api(`/api/v1/sessions/${sid.session_id}`, { method: "DELETE" }).catch(() => {});
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "slash-autocomplete", checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
  console.log("LIVE VALIDATION PASSED");
};

main().catch((err) => {
  console.error("slash-autocomplete drill failed:", err.message);
  process.exit(1);
});
