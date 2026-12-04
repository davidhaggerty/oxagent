#!/usr/bin/env node
// Drill: keyboard-complete providers wizard (keyboard & a11y lens — the ui
// loop's K column). The whole providers connection journey driven
// keyboard-only, no mouse: Tab to the gear → Enter (menu) → Tab to
// Providers… → Enter (modal takes focus) → Tab to Add shared connection →
// Enter (form) → Tab + type into name/base URL → Tab to Detect Models →
// Enter (discovers against the fake provider) → Tab to Create Connection →
// Enter (saves, toasts, returns to the same provider view). Escape exits the
// connection form back to the provider view (the #655 return-layer contract
// on its keyboard path). The walk that preceded this drill found the journey
// already keyboard-complete — this locks it.
//
// NOTE on step budgets: the boot tab order runs through the thread rail
// before the footer gear, so the gear walk uses a generous Tab cap — a
// fixture with many threads is legitimate app state, not a defect.
//
// Usage:
//   npm run drill:providers-keyboard
// Env: OXAGENT_GATEWAY_URL, OXAGENT_GATEWAY_TOKEN, OXMARK_HARNESS_URL,
//      OXAGENT_PROVIDER_PORT (default 1234, the shared fake provider).

import { chromium } from "playwright-core";
import { probeGateway, GATEWAY, TOKEN, HARNESS, PROVIDER_PORT } from "./lib.mjs";

const CONN_NAME = "Keyboard Journey Connection";
const LIVE_URL = `http://127.0.0.1:${PROVIDER_PORT}/v1`;

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const log = (...a) => console.log("[providers-keyboard]", ...a);
const api = (path, options = {}) =>
  fetch(`${GATEWAY}${path}`, { ...options, headers: { "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}`, ...(options.headers || {}) } });

async function cleanup() {
  const cfg = await (await api("/api/v1/provider-config")).json().catch(() => null);
  const conn = (cfg?.connections || []).find((c) => c.display_name === CONN_NAME || c.id === "keyboard_journey_connection");
  if (conn) {
    const res = await api(`/api/v1/provider-config/connections/${encodeURIComponent(conn.id)}`, { method: "DELETE" });
    log(`cleaned up connection ${conn.id}: HTTP ${res.status}`);
  }
}

const main = async () => {
  await probeGateway();
  await cleanup();

  const browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  await page.addInitScript((token) => {
    localStorage.setItem("oxagent.gatewayToken", token);
    localStorage.removeItem("oxagent.selectedSession");
  }, TOKEN);
  await page.goto(HARNESS, { waitUntil: "domcontentloaded" });
  await page.waitForTimeout(1800);
  const focus = () => page.evaluate(() => {
    const el = document.activeElement;
    return {
      tag: el?.tagName || "none", action: el?.dataset?.action || "", menu: el?.dataset?.menu || "",
      name: el?.name || "", type: el?.type || "", label: (el?.innerText || el?.getAttribute("aria-label") || "").trim().slice(0, 28),
    };
  });
  const tabTo = async (predicate, maxSteps) => {
    for (let i = 0; i < maxSteps; i++) {
      const f = await focus();
      if (predicate(f)) return f;
      await page.keyboard.press("Tab");
      await page.waitForTimeout(25);
    }
    return null;
  };

  try {
    // 1. Gear by Tab → Enter opens the settings menu.
    const gear = await tabTo((f) => f.action === "toggle-menu" && f.menu === "app-settings", 120);
    check("gear (Settings) reachable by Tab", Boolean(gear), `stuck at ${(await focus()).tag}/${(await focus()).action}`);
    await page.keyboard.press("Enter");
    await page.waitForTimeout(600);
    const menuOpen = await page.evaluate(() => !!document.querySelector('.overflow-menu[role="menu"]'));
    check("Enter on the gear opens the menu", menuOpen === true);

    // 2. Providers… by Tab → Enter opens the modal with focus inside.
    const providersItem = await tabTo((f) => f.action === "providers", 25);
    check("Providers… item reachable by Tab", Boolean(providersItem), `stuck at ${(await focus()).tag}/${(await focus()).action}`);
    await page.keyboard.press("Enter");
    await page.waitForTimeout(1200);
    const modal = await page.evaluate(() => ({
      open: document.querySelector("#modal")?.hasAttribute("open"),
      focusIn: !!document.activeElement?.closest("#modal"),
      title: document.querySelector("#modalTitle")?.innerText || "",
    }));
    check("Enter on Providers… opens the provider modal", modal.open === true);
    check("focus moves into the provider modal", modal.focusIn === true);
    const entryTitle = modal.title;

    // 3. Add shared connection by Tab → Enter opens the form.
    const newConn = await tabTo((f) => f.action === "new-connection", 80);
    check("Add shared connection reachable by Tab", Boolean(newConn), `stuck at ${(await focus()).tag}/${(await focus()).action}`);
    await page.keyboard.press("Enter");
    await page.waitForSelector('#modal input[name="base_url"]', { timeout: 10000 });
    check("Enter opens the connection form", true);

    // 4. Escape returns to the provider view (keyboard path of the #655
    //    return-layer contract).
    await page.keyboard.press("Escape");
    await page.waitForTimeout(700);
    const escBack = await page.evaluate(() => ({
      open: document.querySelector("#modal")?.hasAttribute("open"),
      title: document.querySelector("#modalTitle")?.innerText || "",
    }));
    check("Escape exits the connection form back to the provider view", escBack.open === true && escBack.title === entryTitle, `title=${escBack.title} entry=${entryTitle}`);

    // 5. Reopen the form and drive the save keyboard-only.
    const newConn2 = await tabTo((f) => f.action === "new-connection", 80);
    await page.keyboard.press("Enter");
    await page.waitForSelector('#modal input[name="base_url"]', { timeout: 10000 });
    const nameField = await tabTo((f) => f.name === "display_name", 30);
    check("connection name field reachable by Tab", Boolean(nameField));
    await page.keyboard.type(CONN_NAME);
    const urlField = await tabTo((f) => f.name === "base_url", 10);
    check("base URL field reachable by Tab", Boolean(urlField));
    await page.keyboard.type(LIVE_URL);
    const detect = await tabTo((f) => f.action === "discover-connection-models", 15);
    check("Detect Models reachable by Tab", Boolean(detect));
    await page.keyboard.press("Enter");
    await page.waitForFunction(() => /connected\.|endpoint reachable|error|could not/i.test(document.querySelector("#connectionModelsLabel")?.innerText || ""), null, { timeout: 15000 });
    const label = await page.evaluate(() => document.querySelector("#connectionModelsLabel")?.innerText?.slice(0, 100) || "");
    check("Enter on Detect discovers models", /^(Connected\.|Endpoint reachable)/i.test(label), label);

    // 6. Create Connection (submit) by Tab → Enter saves.
    let submit = null;
    for (let i = 0; i < 25; i++) {
      const f = await focus();
      if (f.tag === "BUTTON" && f.type === "submit") { submit = f; break; }
      await page.keyboard.press("Tab");
      await page.waitForTimeout(25);
    }
    check("Create Connection reachable by Tab", Boolean(submit));
    await page.keyboard.press("Enter");
    await page.waitForTimeout(2500);
    const saved = await page.evaluate(() => ({
      modalOpen: document.querySelector("#modal")?.hasAttribute("open"),
      title: document.querySelector("#modalTitle")?.innerText || "",
      toast: [...document.querySelectorAll("#toastContainer .toast")].map((t) => t.innerText).join(" | "),
      listed: document.querySelector("#modalContent")?.innerText?.includes("Keyboard Journey Connection") || false,
    }));
    check("Enter on Create Connection saves (toast)", /saved/i.test(saved.toast), saved.toast.slice(0, 100));
    check("keyboard save returns to the same provider view", saved.modalOpen === true && saved.title === entryTitle, `title=${saved.title} entry=${entryTitle}`);
    check("saved connection listed in the provider surface", saved.listed === true);
    const cfg = await (await api("/api/v1/provider-config")).json();
    const conn = (cfg.connections || []).find((c) => c.display_name === CONN_NAME);
    check("connection persisted at row level", Boolean(conn));
  } finally {
    await cleanup();
    await browser.close();
  }

  const failed = results.filter((r) => !r.ok);
  console.log(JSON.stringify({ drill: "providers-keyboard", checks: results.length, failed: failed.length }));
  if (failed.length) process.exit(1);
  console.log("LIVE VALIDATION PASSED");
};

main().catch(async (err) => {
  console.error("providers-keyboard drill failed:", err.message);
  await cleanup();
  process.exit(1);
});
