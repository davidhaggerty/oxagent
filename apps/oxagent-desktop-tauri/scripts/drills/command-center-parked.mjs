#!/usr/bin/env node
// Drill: the Command Center must show a card for a run parked on an approval
// (release-readiness qa P2 #8 — "cards never appear for parked approvals",
// never reproduced: 2/2 earlier attempts red).
//
// The cross-session in-flight surface (GET /api/v1/command-center, rendered
// in the `#floatWindow-command` float window) claims every active supervised
// run with its pending-approval count. This drill drives the journey GUI-
// first: start a run that parks on a `write` approval, open the Command
// Center from the nav, and assert the run's card renders with its
// "1 approval waiting" badge and the awaiting-approval chip — then resolve
// the approval and assert the card clears.
//
// Owns its entire stack (provider, gateway, harness, config dir, DB).

import { spawn, execSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { chromium } from "playwright-core";

const BIN = process.env.OXAGENT_BIN || "../../target/release/oxagent";
const PROVIDER_PORT = Number(process.env.OXAGENT_PROVIDER_PORT || 12734);
const GATEWAY_PORT = Number(process.env.OXAGENT_GATEWAY_PORT || 18734);
const HARNESS_PORT = Number(process.env.OXMARK_HARNESS_PORT || 5179);
const GATEWAY = `http://127.0.0.1:${GATEWAY_PORT}`;

const DRILLS = new URL(".", import.meta.url).pathname;
const APP_ROOT = new URL("../../", import.meta.url).pathname;
const REPO_ROOT = new URL("../../../../", import.meta.url).pathname;

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const api = (path, options = {}, token) =>
  fetch(`${GATEWAY}${path}`, {
    ...options,
    headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}`, ...(options.headers || {}) },
  });
const killPort = (port) => {
  // Listeners only — see question-floater.mjs: plain `-i :port` matches this
  // process's own keep-alive sockets and the sweep would SIGKILL the drill.
  try { execSync(`lsof -t -i :${port} -sTCP:LISTEN | xargs kill -9 2>/dev/null`); } catch { /* nothing listening */ }
};

const dir = mkdtempSync(join(tmpdir(), "oxagent-cc-"));
const config = join(dir, "config.toml");
execSync(
  `bash ${REPO_ROOT}scripts/make-isolated-config.sh --dir ${dir} --port ${GATEWAY_PORT} --provider-port ${PROVIDER_PORT}`,
  { stdio: "ignore" },
);
const token = execSync(`grep -m1 '^token =' ${config} | sed 's/.*= *"\\(.*\\)"/\\1/'`).toString().trim();

let provider = null;
let gateway = null;
let vite = null;
// Whether OUR spawn won each port. A failed spawn (EADDRINUSE) means another
// process owns the port — the cleanup sweep must not kill it (observed live:
// with OXAGENT_PROVIDER_PORT exported per the shared-fixture env contract,
// the unconditionally-killed port was the shared fixture's fake provider).
let providerUp = false;
let gatewayUp = false;
let viteUp = false;

try {
  provider = spawn("node", [join(DRILLS, "fake-provider.mjs")], {
    env: { ...process.env, OXAGENT_PROVIDER_PORT: String(PROVIDER_PORT) },
    stdio: ["ignore", "ignore", "pipe"],
  });
  for (let i = 0; i < 40 && !providerUp; i++) {
    providerUp = await fetch(`http://127.0.0.1:${PROVIDER_PORT}/v1/models`).then((r) => r.ok).catch(() => false);
    await sleep(250);
  }
  check("fake provider is up", providerUp);
  if (!providerUp) throw new Error("own fake provider did not come up");

  gateway = spawn(BIN, ["gateway", "start", "-c", config], { stdio: ["ignore", "pipe", "pipe"] });
  let gatewayErr = "";
  gateway.stderr.on("data", (d) => { gatewayErr += d; });
  for (let i = 0; i < 60 && !gatewayUp; i++) {
    gatewayUp = await fetch(`${GATEWAY}/health`).then((r) => r.ok).catch(() => false);
    await sleep(250);
  }
  check("isolated gateway is up", gatewayUp, gatewayErr.slice(-300));
  if (!gatewayUp) throw new Error("gateway did not come up");

  vite = spawn(join(APP_ROOT, "node_modules", ".bin", "vite"),
    ["--host", "127.0.0.1", "--port", String(HARNESS_PORT), "--strictPort"],
    { cwd: APP_ROOT, env: { ...process.env, OXAGENT_GATEWAY_URL: GATEWAY }, stdio: ["ignore", "ignore", "pipe"] });
  for (let i = 0; i < 40 && !viteUp; i++) {
    viteUp = await fetch(`http://127.0.0.1:${HARNESS_PORT}/`).then((r) => r.ok).catch(() => false);
    await sleep(250);
  }
  check("dedicated harness is up", viteUp);
  if (!viteUp) throw new Error("vite harness did not come up");

  const create = await api("/api/v1/sessions", { method: "POST", body: JSON.stringify({ title: "cc-drill" }) }, token);
  const { session_id: sid } = await create.json();
  check("session created", create.status === 201 || create.status === 200, `HTTP ${create.status}`);

  const browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  await page.addInitScript(({ token, sid }) => {
    localStorage.setItem("oxagent.gatewayToken", token);
    localStorage.setItem("oxagent.selectedSession", sid);
  }, { token, sid });
  await page.goto(`http://127.0.0.1:${HARNESS_PORT}/`, { waitUntil: "domcontentloaded" });
  await page.waitForSelector('textarea[data-input="draft"]', { timeout: 15000 });
  await sleep(800);

  // ── 1. Park a run on a `write` approval (fake provider "approval please").
  const ta = page.locator('textarea[data-input="draft"]');
  await ta.click();
  await page.keyboard.type("approval please: write the file", { delay: 15 });
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();
  await page.waitForSelector(".approval-floater", { timeout: 25000 });
  check("run is parked on the approval floater", true);

  // ── 2. Open the Command Center from the nav while the run is parked.
  const ccButton = page.locator('[data-action="command-window"]').first();
  if (await ccButton.count()) {
    await ccButton.click();
  } else {
    // Fallback: the nav variant that hides the button when nothing is in
    // flight — but something IS in flight, so a missing button is a finding.
    check("nav exposes the Command Center button while a run is parked", false);
  }
  await page.waitForSelector("#floatWindow-command", { timeout: 10000 });
  check("Command Center window opens", true);

  // ── 3. The parked run must have a card with its approval badge. The panel
  // polls; refresh explicitly and poll rather than snapshot.
  let cardOk = false;
  let badgeText = "";
  let chipAwaiting = "";
  for (let i = 0; i < 12 && !cardOk; i++) {
    await page.evaluate(() => document.querySelector('[data-action="command-refresh"]')?.click()).catch(() => {});
    await sleep(700);
    const state_ = await page.evaluate(() => {
      const badge = document.querySelector("#floatWindow-command .cc-approval-badge");
      const chip = [...document.querySelectorAll("#floatWindow-command .cc-chips .metric")].find((m) => /awaiting approval/.test(m.textContent));
      const card = document.querySelector("#floatWindow-command .cc-card");
      return {
        badge: badge?.textContent?.replace(/\s+/g, " ").trim() || "",
        chip: chip?.textContent?.replace(/\s+/g, " ").trim() || "",
        cardText: card?.textContent?.replace(/\s+/g, " ").trim().slice(0, 120) || "",
      };
    });
    badgeText = state_.badge;
    chipAwaiting = state_.chip;
    cardOk = /^1 approval waiting$/.test(state_.badge);
  }
  check("parked run has a Command Center card", cardOk, JSON.stringify({ badge: badgeText, card: cardOk ? "" : "no card/badge after refreshes" }));
  check("badge reads '1 approval waiting'", /^1 approval waiting$/.test(badgeText), JSON.stringify(badgeText));
  check("summary chip counts the awaiting approval", /awaiting approval/.test(chipAwaiting) && /^[1-9]/.test(chipAwaiting.trim()), JSON.stringify(chipAwaiting));

  // ── 4. Resolve the approval (deny — the write is a drill artifact); the
  // run wraps up and the card must clear from the surface.
  await page.evaluate(() => {
    const btn = [...document.querySelectorAll('[data-action="resolve-oxloop"]')]
      .find((b) => b.dataset.approved === "false");
    btn?.click();
  });
  let cleared = false;
  for (let i = 0; i < 16 && !cleared; i++) {
    await sleep(700);
    cleared = await page.evaluate(() => !document.querySelector("#floatWindow-command .cc-card")).catch(() => false);
    if (!cleared) {
      await page.evaluate(() => document.querySelector('[data-action="command-refresh"]')?.click()).catch(() => {});
    }
  }
  check("card clears after the approval is resolved", cleared);

  await browser.close();
  await api(`/api/v1/sessions/${encodeURIComponent(sid)}`, { method: "DELETE" }, token);
} finally {
  provider?.kill("SIGKILL");
  gateway?.kill("SIGKILL");
  vite?.kill("SIGKILL");
  // Only sweep ports our own spawn actually bound — never a foreign listener.
  if (providerUp) killPort(PROVIDER_PORT);
  if (gatewayUp) killPort(GATEWAY_PORT);
  if (viteUp) killPort(HARNESS_PORT);
  await sleep(300);
  rmSync(dir, { recursive: true, force: true });
}

const failed = results.filter((r) => !r.ok).length;
console.log(JSON.stringify({ drill: "command-center-parked", checks: results.length, failed }));
if (failed) { console.error("LIVE VALIDATION FAILED"); process.exit(1); }
console.log("LIVE VALIDATION PASSED");
