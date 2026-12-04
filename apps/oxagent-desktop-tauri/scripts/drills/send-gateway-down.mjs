#!/usr/bin/env node
// Drill: send-while-gateway-down must never swallow the message (e2e soak F10).
//
// The composer clears the draft optimistically at dispatch. When the gateway
// is unreachable the transport failure arrives as an error EVENT (category
// "network") from both the Tauri shell and the web harness — not an invoke
// rejection — so the failure path must (a) surface a visible error card and
// (b) put the draft back. This drill reproduces the exact user journey:
//
//   1. Spawns its own gateway (release binary) on an isolated config.
//   2. Types a draft, SIGKILLs the gateway, clicks Send.
//   3. Asserts a visible error card AND the draft restored (composer +
//      localStorage).
//   4. Restarts the gateway, reloads, re-sends the restored draft and
//      asserts it lands in the session history (DB ground truth).
//
// Owns its own gateway + vite harness + config dir; cleans all of them up.
// The shared fake provider must be answering. Fails loudly otherwise.

import { spawn, execSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { chromium } from "playwright-core";

// Screenshots land beside the drill so a later cycle can compare the surface
// across view states without re-deriving it.
const EVIDENCE_DIR = process.env.OXAGENT_DRILL_EVIDENCE_DIR || join(tmpdir(), "oxagent-drill-evidence");
mkdirSync(EVIDENCE_DIR, { recursive: true });

const BIN = process.env.OXAGENT_BIN || "../../target/release/oxagent";
const PROVIDER_PORT = Number(process.env.OXAGENT_PROVIDER_PORT || 1234);
const GATEWAY_PORT = Number(process.env.OXAGENT_GATEWAY_PORT || 18796);
const HARNESS_PORT = Number(process.env.OXMARK_HARNESS_PORT || 5177);
const GATEWAY = `http://127.0.0.1:${GATEWAY_PORT}`;
const DRAFT = "F10 drill: this draft must survive a dead gateway";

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

// ── 0. Preconditions: fake provider answering; port actually free.
const providerUp = await fetch(`http://127.0.0.1:${PROVIDER_PORT}/v1/models`)
  .then((r) => r.ok)
  .catch(() => false);
check("fake provider is answering", providerUp, `start it: npm run drill:fake-provider`);
if (!providerUp) {
  console.log(JSON.stringify({ drill: "send-gateway-down", checks: results.length, failed: results.length }));
  process.exit(1);
}

const dir = mkdtempSync(join(tmpdir(), "oxagent-f10-"));
const config = join(dir, "config.toml");
execSync(`bash ${REPO_ROOT}scripts/make-isolated-config.sh --dir ${dir} --port ${GATEWAY_PORT} --provider-port ${PROVIDER_PORT}`, { stdio: "ignore" });
const token = execSync(`grep -m1 '^token =' ${config} | sed 's/.*= *"\\(.*\\)"/\\1/'`).toString().trim();

let gateway = null;
let vite = null;
let viteErr = "";
const killPort = (port) => {
  // Listeners only: plain `-i :port` also matches this drill's own keep-alive
  // client sockets, and the sweep would SIGKILL the drill itself.
  try { execSync(`lsof -t -i :${port} -sTCP:LISTEN | xargs kill -9 2>/dev/null`); } catch { /* nothing listening */ }
};
const startGateway = async () => {
  gateway = spawn(BIN, ["gateway", "start", "-c", config], { stdio: ["ignore", "pipe", "pipe"] });
  let stderr = "";
  gateway.stderr.on("data", (d) => { stderr += d; });
  for (let i = 0; i < 60; i++) {
    const up = await fetch(`${GATEWAY}/health`).then((r) => r.ok).catch(() => false);
    if (up) return true;
    await sleep(250);
  }
  throw new Error(`gateway did not come up on :${GATEWAY_PORT}\n${stderr.slice(-400)}`);
};

try {
  // ── 1. Own gateway + own vite harness (proxy target fixed at server start).
  await startGateway();
  check("isolated gateway is up", true);
  // Spawn the real vite binary (not npx) so the kill below actually reaches
  // the server process, and sweep the port in the finally as a backstop.
  vite = spawn(join(APP_ROOT, "node_modules", ".bin", "vite"),
    ["--host", "127.0.0.1", "--port", String(HARNESS_PORT), "--strictPort"],
    {
      cwd: APP_ROOT,
      env: { ...process.env, OXAGENT_GATEWAY_URL: GATEWAY },
      stdio: ["ignore", "ignore", "pipe"],
    });
  vite.stderr.on("data", (d) => { viteErr += d; });
  let viteUp = false;
  for (let i = 0; i < 40 && !viteUp; i++) {
    viteUp = await fetch(`http://127.0.0.1:${HARNESS_PORT}/`).then((r) => r.ok).catch(() => false);
    await sleep(250);
  }
  check("dedicated harness is up", viteUp);
  if (!viteUp) throw new Error("vite harness did not come up");

  const create = await api("/api/v1/sessions", { method: "POST", body: JSON.stringify({ title: "f10-drill" }) }, token);
  const { session_id: sid } = await create.json();
  check("session created", create.status === 201 || create.status === 200, `HTTP ${create.status}`);

  // ── 2. Type the draft against the LIVE gateway.
  const browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  await page.addInitScript(({ token, sid }) => {
    localStorage.setItem("oxagent.gatewayToken", token);
    localStorage.setItem("oxagent.selectedSession", sid);
  }, { token, sid });
  await page.goto(`http://127.0.0.1:${HARNESS_PORT}/`, { waitUntil: "domcontentloaded" });
  await page.waitForSelector('textarea[data-input="draft"]', { timeout: 15000 });
  await sleep(800);
  const ta = page.locator('textarea[data-input="draft"]');
  await ta.click();
  await page.keyboard.type(DRAFT, { delay: 15 });
  const baseline = await ta.inputValue();
  check("baseline: draft in composer", baseline === DRAFT);

  // ── 3. Kill the gateway, then click Send.
  gateway.kill("SIGKILL");
  await sleep(1000);
  const down = await fetch(`${GATEWAY}/health`).then(() => false).catch(() => true);
  check("gateway is down", down);

  await page.locator('form[data-form="send-message"] button[type="submit"]').click();

  // The fix contract: a visible error card AND the draft restored — within a
  // few seconds, not never. Poll rather than snapshot: the terminal frame and
  // the durable card land on slightly different clocks.
  let surfaced = null;
  let restoredComposer = false;
  let restoredLS = false;
  for (let i = 0; i < 20; i++) {
    surfaced = await page.evaluate(() => ({
      card: document.querySelector(".error-message")?.textContent?.replace(/\s+/g, " ").trim().slice(0, 140) || null,
      banner: document.querySelector('[role="alert"]')?.textContent?.replace(/\s+/g, " ").trim().slice(0, 140) || null,
      toast: document.querySelector("#toastContainer .toast")?.textContent?.replace(/\s+/g, " ").trim().slice(0, 140) || null,
    }));
    restoredComposer = (await ta.inputValue()) === DRAFT;
    restoredLS = await page.evaluate((draft) =>
      Object.values(JSON.parse(localStorage.getItem("oxagent.drafts") || "{}")).some((d) => (d || "") === draft), DRAFT);
    if ((surfaced.card || surfaced.banner || surfaced.toast) && restoredComposer) break;
    await sleep(500);
  }
  const errText = surfaced?.card || surfaced?.banner || surfaced?.toast;
  check("visible error surfaced on send-while-down", Boolean(errText), errText || "no error anywhere after 10s");
  check("draft restored in composer", restoredComposer, JSON.stringify((await ta.inputValue()).slice(0, 60)));
  check("draft persisted in localStorage", restoredLS);

  // ONE surface for the failure. The durable error card owns a client-side
  // failure (no gateway run record exists), so the run-status banner must not
  // mirror it into a second Retry/Dismiss pair — one failure, one decision.
  // Counted here, in the real rendered app, so the metric can't drift back.
  const oneSurface = await page.evaluate(() => {
    const cards = document.querySelectorAll(".error-message").length;
    const banners = document.querySelectorAll(".run-banner").length;
    return { total: cards + banners, cards, banners };
  });
  check(
    "one surface for the failure (card only, no mirrored banner)",
    oneSurface.total === 1 && oneSurface.cards === 1,
    `card ${oneSurface.cards} + banner ${oneSurface.banners}`,
  );

  // ── 3b. The other view state. A rendered change is checked across states,
  // not just the one the journey happened to land in: light theme, the same
  // failure, re-triggered so the (in-memory) durable card is really repainted
  // rather than carried over. The one-surface contract must hold there too —
  // a card that reads as an error in one theme and a banner in the other is
  // still two popups.
  await page.screenshot({ path: join(EVIDENCE_DIR, "failure-card-dark.png") });
  await page.evaluate(() => localStorage.setItem("oxagent.theme", "light"));
  await page.reload({ waitUntil: "domcontentloaded" });
  await page.waitForSelector('textarea[data-input="draft"]', { timeout: 15000 });
  await sleep(800);
  await ta.click();
  await page.keyboard.type(DRAFT, { delay: 10 });
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();
  let lightSurfaces = null;
  for (let i = 0; i < 20; i++) {
    lightSurfaces = await page.evaluate(() => ({
      cards: document.querySelectorAll(".error-message").length,
      banners: document.querySelectorAll(".run-banner").length,
      theme: document.documentElement.dataset.theme || document.documentElement.getAttribute("data-theme") || "",
    }));
    if (lightSurfaces.cards + lightSurfaces.banners > 0) break;
    await sleep(500);
  }
  check(
    "one surface in light theme too (cross-view-state)",
    lightSurfaces.cards === 1 && lightSurfaces.banners === 0,
    `card ${lightSurfaces.cards} + banner ${lightSurfaces.banners} (theme ${lightSurfaces.theme || "unset"})`,
  );
  await page.screenshot({ path: join(EVIDENCE_DIR, "failure-card-light.png") });
  await page.evaluate(() => localStorage.setItem("oxagent.theme", "dark"));
  // That leg typed and sent its own copy, so hand step 4 back the exact draft
  // it asserts on (the app persists the composer as it is set here).
  await ta.fill(DRAFT);
  await sleep(300);

  // ── 4. Restart the gateway; reload; the draft must still be there; sending
  // it for real must land it in the session history (DB ground truth).
  await startGateway();
  check("gateway restarted", true);
  // The reload needs the harness — prove it is still serving before relying
  // on it, with the vite stderr tail if it is not.
  const harnessUp = await fetch(`http://127.0.0.1:${HARNESS_PORT}/`).then((r) => r.ok).catch(() => false);
  if (!harnessUp) throw new Error(`harness died mid-drill\nvite stderr: ${viteErr.slice(-400)}`);
  await page.reload({ waitUntil: "domcontentloaded" });
  await page.waitForSelector('textarea[data-input="draft"]', { timeout: 15000 });
  await sleep(1200);
  const restored = await ta.inputValue();
  check("draft restored after restart + reload", restored === DRAFT, JSON.stringify(restored.slice(0, 60)));

  if (restored === DRAFT) {
    await page.locator('form[data-form="send-message"] button[type="submit"]').click();
    let landed = false;
    for (let i = 0; i < 24 && !landed; i++) {
      await sleep(500);
      const hist = await api(`/api/v1/sessions/${encodeURIComponent(sid)}/history`, {}, token);
      const rows = (await hist.json()).history || [];
      landed = rows.some((m) => (m.content || "") === DRAFT);
    }
    check("retried message landed in history (DB ground truth)", landed);
  }

  // The error card must be dismissible (no permanent scar).
  const dismissable = await page.evaluate(() => {
    const btn = document.querySelector('.error-message [data-action="dismiss-stream-error"]');
    if (btn) btn.click();
    return Boolean(btn);
  });
  if (dismissable) await sleep(400);
  const cardGone = await page.evaluate(() => !document.querySelector(".error-message"));
  check("error card dismissible (or already cleared by the successful retry)", cardGone);
  // Dismissal is a promise that the failure is handled: no surface may stand
  // in its place, and none may come back on the next paint.
  const afterDismiss = await page.evaluate(() => {
    document.querySelector('[data-action="dismiss-stream-error"]')?.click();
    return {
      card: document.querySelectorAll(".error-message").length,
      banner: document.querySelectorAll(".run-banner").length,
    };
  });
  await sleep(400);
  const settled = await page.evaluate(() => ({
    card: document.querySelectorAll(".error-message").length,
    banner: document.querySelectorAll(".run-banner").length,
  }));
  check(
    "dismissal retires the failure completely",
    settled.card + settled.banner === 0,
    `card ${afterDismiss.card} + banner ${afterDismiss.banner} → card ${settled.card} + banner ${settled.banner}`,
  );

  await browser.close();
  await api(`/api/v1/sessions/${encodeURIComponent(sid)}`, { method: "DELETE" }, token);
} finally {
  gateway?.kill("SIGKILL");
  vite?.kill("SIGKILL");
  killPort(GATEWAY_PORT);
  killPort(HARNESS_PORT);
  await sleep(300);
  rmSync(dir, { recursive: true, force: true });
}

const failed = results.filter((r) => !r.ok).length;
console.log(JSON.stringify({ drill: "send-gateway-down", checks: results.length, failed }));
if (failed) { console.error("LIVE VALIDATION FAILED"); process.exit(1); }
console.log("LIVE VALIDATION PASSED");
