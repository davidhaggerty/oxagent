#!/usr/bin/env node
// Drill: the posture dial round trip (implementation plan C7).
//
// Set the thread to `trusted` through the real PATCH route, send a
// workspace-shaped ask that the fake provider answers with prose only, and
// pin trusted's contract end to end: the run completes on the first answer
// (the tool-required/completion/verification/narration holds never fire —
// zero `*.nudge` rows in the event log), and the composer's trusted badge
// says so out loud. The isolated config's built-in posture stays balanced —
// the override wins, which is the cascade the drill also asserts on the GET.
//
// Owns its entire stack (provider, gateway, harness, config dir, DB).

import { spawn, execSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { chromium } from "playwright-core";

const BIN = process.env.OXAGENT_BIN || "../../target/release/oxagent";
const PROVIDER_PORT = Number(process.env.OXAGENT_PROVIDER_PORT || 12737);
const GATEWAY_PORT = Number(process.env.OXAGENT_GATEWAY_PORT || 18737);
const HARNESS_PORT = Number(process.env.OXMARK_HARNESS_PORT || 5182);
const GATEWAY = `http://127.0.0.1:${GATEWAY_PORT}`;

const DRILLS = new URL(".", import.meta.url).pathname;
const APP_ROOT = new URL("../../", import.meta.url).pathname;
const REPO_ROOT = new URL("../../../../", import.meta.url).pathname;

const DEFAULT_REPLY = "Hello from the fake provider — the stream is alive.";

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
const dbRead = (db, sql) =>
  execSync(`sqlite3 ${JSON.stringify(db)} ${JSON.stringify(sql)}`).toString().trim();
const killPort = (port) => {
  try { execSync(`lsof -t -i :${port} -sTCP:LISTEN | xargs kill -9 2>/dev/null`); } catch { /* nothing listening */ }
};

const dir = mkdtempSync(join(tmpdir(), "oxagent-posture-"));
const config = join(dir, "config.toml");
execSync(
  `bash ${REPO_ROOT}scripts/make-isolated-config.sh --dir ${dir} --port ${GATEWAY_PORT} --provider-port ${PROVIDER_PORT}`,
  { stdio: "ignore" },
);
const token = execSync(`grep -m1 '^token =' ${config} | sed 's/.*= *"\\(.*\\)"/\\1/'`).toString().trim();
const db = join(dir, "memory.db");

let provider = null;
let gateway = null;
let vite = null;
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

  // ── 1. Create the thread and set the posture through the real route.
  const create = await api("/api/v1/sessions", { method: "POST", body: JSON.stringify({ title: "posture-drill" }) }, token);
  const { session_id: sid } = await create.json();
  check("session created", create.status === 201 || create.status === 200, `HTTP ${create.status}`);

  const patched = await api(`/api/v1/sessions/${encodeURIComponent(sid)}/loop-posture`,
    { method: "PATCH", body: JSON.stringify({ loop_posture: "trusted" }) }, token);
  const patchedBody = await patched.json();
  check("PATCH loop-posture = trusted", patched.status === 200 && patchedBody.loop_posture === "trusted",
    JSON.stringify(patchedBody).slice(0, 200));

  const get = await api(`/api/v1/sessions/${encodeURIComponent(sid)}/loop-posture`, {}, token);
  const getBody = await get.json();
  check("GET shows the override above the configured default",
    getBody.loop_posture === "trusted" && getBody.configured_loop_posture === "balanced",
    JSON.stringify(getBody).slice(0, 200));

  // Unknown names are rejected at the boundary (enum-strict).
  const bad = await api(`/api/v1/sessions/${encodeURIComponent(sid)}/loop-posture`,
    { method: "PATCH", body: JSON.stringify({ loop_posture: "handholdong" }) }, token);
  check("typoed posture is rejected with an error body",
    bad.status === 400 && typeof (await bad.json()).error === "string",
    `HTTP ${bad.status}`);

  // ── 2. Send a workspace-shaped ask; the provider answers prose-only.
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
  await page.keyboard.type("fix the flaky test about logout state", { delay: 15 });
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();

  // ── 3. Trusted honors the prose-only answer: one user turn, one
  // assistant reply, no hold ever fires in the event log.
  let assistant = null;
  for (let i = 0; i < 60 && !assistant; i++) {
    await sleep(500);
    const res = await api(`/api/v1/sessions/${encodeURIComponent(sid)}/history`, {}, token);
    const rows = (await res.json()).history || [];
    assistant = [...rows].reverse().find((m) => m.role === "assistant") || null;
    if (assistant && !assistant.content) assistant = null;
  }
  check("prose-only answer completed the run", Boolean(assistant), "no assistant reply within 30s");
  check("the fake provider's default reply landed verbatim (first answer honored)",
    String(assistant?.content || "").includes(DEFAULT_REPLY),
    JSON.stringify(String(assistant?.content || "").slice(0, 80)));

  let nudges = 0;
  for (let i = 0; i < 10; i++) {
    nudges = Number(dbRead(db, `select count(*) from agent_run_events where name like '%.nudge'`).trim() || 0);
    if (nudges > 0) break;
    await sleep(300);
  }
  check("event stream shows no holds at trusted", nudges === 0, `nudges=${nudges}`);

  // ── 4. The composer badge says so out loud (hydrated on thread select).
  let badge = "";
  for (let i = 0; i < 40 && !badge; i++) {
    await sleep(500);
    badge = await page.evaluate(() => {
      const el = document.querySelector(".posture-hint");
      return el?.textContent?.includes("second-guess completion") ? el.textContent : "";
    });
  }
  check("trusted badge visible in the composer", badge.includes("Trusted"), badge.slice(0, 100));

  await browser.close();
  await api(`/api/v1/sessions/${encodeURIComponent(sid)}`, { method: "DELETE" }, token);
} finally {
  provider?.kill("SIGKILL");
  gateway?.kill("SIGKILL");
  vite?.kill("SIGKILL");
  if (providerUp) killPort(PROVIDER_PORT);
  if (gatewayUp) killPort(GATEWAY_PORT);
  if (viteUp) killPort(HARNESS_PORT);
  await sleep(300);
  rmSync(dir, { recursive: true, force: true });
}

const failed = results.filter((r) => !r.ok).length;
console.log(JSON.stringify({ drill: "posture-round-trip", checks: results.length, failed }));
process.exit(failed ? 1 : 0);
