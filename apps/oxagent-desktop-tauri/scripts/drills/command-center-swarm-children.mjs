#!/usr/bin/env node
// Drill: Command Center swarm-children cards.
//
// The last uncovered half of the old qa-P2 #8 claim: proved the
// parked-approval card; this drill proves the NESTED child rows — during a
// live Grug wave, the Command Center must render the parent run card with
// its `cc-card--child` rows (the specialist each child runs on).
//
// The fake provider's slow child mode holds the wave open long enough to
// observe it live: the Big Brain calls swarm_spawn, the delegated
// "patch note slow" task makes the child take ~8s on its workspace_patch.
// Server truth closes the drill: the swarm run + child rows completed.

import { spawn, execSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { chromium } from "playwright-core";

const BIN = process.env.OXAGENT_BIN || "../../target/release/oxagent";
const PROVIDER_PORT = Number(process.env.OXAGENT_PROVIDER_PORT || 12744);
const GATEWAY_PORT = Number(process.env.OXAGENT_GATEWAY_PORT || 18744);
const HARNESS_PORT = Number(process.env.OXMARK_HARNESS_PORT || 5184);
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
  try { execSync(`lsof -t -i :${port} -sTCP:LISTEN | xargs kill -9 2>/dev/null`); } catch { /* nothing listening */ }
};

const dir = mkdtempSync(join(tmpdir(), "oxagent-ccswarm-"));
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

  // The swarm roster needs a Small Brain; upsert the grug profile against the
  // fake provider (idempotent fixture — roster reads SQLite).
  const put = await api("/api/v1/provider-config/providers/grug", {
    method: "PUT",
    body: JSON.stringify({
      name: "Grug",
      role: "small",
      base_url: `http://localhost:${PROVIDER_PORT}/v1`,
      model: "auto",
      provider_type: "local",
      api_mode: "chat_completions",
    }),
  }, token);
  check("grug small-brain profile upserted", put.ok, `HTTP ${put.status}`);

  vite = spawn(join(APP_ROOT, "node_modules", ".bin", "vite"),
    ["--host", "127.0.0.1", "--port", String(HARNESS_PORT), "--strictPort"],
    { cwd: APP_ROOT, env: { ...process.env, OXAGENT_GATEWAY_URL: GATEWAY }, stdio: ["ignore", "ignore", "pipe"] });
  for (let i = 0; i < 40 && !viteUp; i++) {
    viteUp = await fetch(`http://127.0.0.1:${HARNESS_PORT}/`).then((r) => r.ok).catch(() => false);
    await sleep(250);
  }
  check("dedicated harness is up", viteUp);
  if (!viteUp) throw new Error("vite harness did not come up");

  const create = await api("/api/v1/sessions", { method: "POST", body: JSON.stringify({ title: "cc-swarm-drill" }) }, token);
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

  // ── 1. Arm Swarm through the composer footer's Agents pill; bootstrap the
  // non-repo workspace through the confirm flow; set the unattended policy so
  // the child's patch executes.
await page.locator(".agents-pill > summary").click();
  // Grug is Off/On; a deliberate launch is the popover's quick action.
  await page.locator('.agents-pill [data-action="arm-swarm-launch"]').click();
  await page.waitForSelector(".swarm-hint--warning", { timeout: 20000 }).catch(() => {});
  const bootstrapBtn = page.locator('[data-action="git-bootstrap"]');
  if (await bootstrapBtn.count()) {
    await bootstrapBtn.click();
    await page.waitForSelector('#modal button:has-text("Initialize Git")', { timeout: 15000 });
    await page.locator('#modal button:has-text("Initialize Git")').last().click();
    await sleep(1500);
  }
  await page.waitForSelector(".swarm-launch-bar", { timeout: 45000 });
  await page.locator('[data-action="swarm-settings"]').first().click();
  await page.waitForSelector('#modal[open] [data-action="swarm-approval-policy"]', { timeout: 15000 });
  await page.locator('#modal [data-action="swarm-approval-policy"]').selectOption("unattended");
  await page.locator('#modal button[type="submit"]').click();
  await page.waitForSelector("#modal[open]", { state: "detached", timeout: 15000 });
  check("swarm mode armed, workspace bootstrapped, unattended policy set", true);

  // ── 2. Launch the wave; the slow child holds it open ~8s.
  const ta = page.locator('textarea[data-input="draft"]');
  await ta.click();
  await ta.fill("swarm please delegate the patch note slow task");
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();

  // ── 3. Open the Command Center MID-WAVE and assert the nested child card.
  await page.locator('[data-action="command-window"]').first().click();
  await page.waitForSelector("#floatWindow-command", { timeout: 10000 });
  let childCard = null;
  for (let i = 0; i < 40 && !childCard; i++) {
    await sleep(500);
    childCard = await page.evaluate(() => {
      const card = document.querySelector("#floatWindow-command .cc-card--child");
      return card ? { text: card.textContent.replace(/\s+/g, " ").trim().slice(0, 160) } : null;
    });
    if (!childCard) {
      await page.evaluate(() => document.querySelector('[data-action="command-refresh"]')?.click()).catch(() => {});
    }
  }
  check("live child card renders nested in the Command Center", Boolean(childCard), childCard ? childCard.text : "no cc-card--child during the wave");
  check("child card names the grug specialist", Boolean(childCard && /grug/i.test(childCard.text)), childCard?.text || "");

  // ── 4. The wave completes; server truth: run + child rows completed.
  let run = null;
  for (let i = 0; i < 240 && !run; i++) {
    await sleep(500);
    const runsBody = await api(`/api/v1/sessions/${encodeURIComponent(sid)}/swarm/runs`, {}, token).then((r) => r.json()).catch(() => null);
    run = (runsBody?.runs || []).find((r) => r.status === "completed") || null;
  }
  check("swarm run completed on the server", Boolean(run));
  if (run) {
    const snap = await api(`/api/v1/sessions/${encodeURIComponent(sid)}/swarm/runs/${run.swarm_run_id}`, {}, token).then((r) => r.json());
    const child = (snap?.children || [])[0];
    check("child row completed with the grug specialist (DB ground truth)", child?.status === "completed" && child?.specialist === "grug", JSON.stringify(child?.status));
  }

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
console.log(JSON.stringify({ drill: "command-center-swarm-children", checks: results.length, failed }));
if (failed) { console.error("LIVE VALIDATION FAILED"); process.exit(1); }
console.log("LIVE VALIDATION PASSED");
