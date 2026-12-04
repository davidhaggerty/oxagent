#!/usr/bin/env node
// Drill: the F1b timeout contract, re-driven on the release build (the last
// unverified P1-class half in the re-drive table).
//
// The soak fix moved the total-request deadline OFF streaming responses (it
// killed legitimate long generations mid-body) onto two purpose-built guards:
// the streaming byte-idle deadline (`timeout_seconds` without a completed
// body) and the non-streaming per-request total deadline, with keep-alive
// zombies bounded separately by the 600s stall watch. This drill drives both
// halves with a provider that accepts requests and goes SILENT:
//
//   A. a streaming chat turn hangs mid-body → the byte-idle deadline fires
//      (~timeout_seconds), a classified timeout error renders (no brick, no
//      hang), and the run fails cleanly;
//   B. `/compact` routes its one-shot summarizer through the same dead
//      provider → the deadline fires and the documented preview-digest
//      fallback kicks in ("a summarization failure can never break a run").
//
// The fixture config pins `timeout_seconds = 3` and `protect_last_n = 1`
// so both deadlines are fast and the older compaction prefix is non-empty.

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
  // Listeners only — see question-floater.mjs: plain `-i :port` matches this
  // process's own keep-alive sockets and the sweep would SIGKILL the drill.
  try { execSync(`lsof -t -i :${port} -sTCP:LISTEN | xargs kill -9 2>/dev/null`); } catch { /* nothing listening */ }
};

const dir = mkdtempSync(join(tmpdir(), "oxagent-timeout-"));
const config = join(dir, "config.toml");
execSync(
  `bash ${REPO_ROOT}scripts/make-isolated-config.sh --dir ${dir} --port ${GATEWAY_PORT} --provider-port ${PROVIDER_PORT}`,
  { stdio: "ignore" },
);
// Fast deadlines + a non-empty older compaction prefix (see header).
execSync(`sed -i '' -e 's/^timeout_seconds = .*/timeout_seconds = 3/' -e 's/^protect_last_n = .*/protect_last_n = 1/' ${JSON.stringify(config)}`);
const token = execSync(`grep -m1 '^token =' ${config} | sed 's/.*= *"\\(.*\\)"/\\1/'`).toString().trim();
const db = join(dir, "memory.db");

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

  const create = await api("/api/v1/sessions", { method: "POST", body: JSON.stringify({ title: "timeout-drill" }) }, token);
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
  const ta = page.locator('textarea[data-input="draft"]');

  // ── Leg A: a streaming turn whose provider goes silent mid-body. The
  // byte-idle deadline must abort the stream with a NAMED timeout error and
  // the run must fail cleanly — not hang, not brick the UI.
  await ta.click();
  await page.keyboard.type("hang please: answer me", { delay: 15 });
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();

  let errorText = "";
  let errored = false;
  for (let i = 0; i < 40 && !errored; i++) {
    await sleep(500);
    errorText = await page.evaluate(() => {
      const card = document.querySelector(".error-message")?.textContent || "";
      const alert = document.querySelector('[role="alert"]')?.textContent || "";
      return `${card} ${alert}`.replace(/\s+/g, " ");
    });
    errored = /idle timeout|timed out|provider timeout/i.test(errorText);
  }
  check("stalled stream surfaces a classified timeout error", errored, errorText.slice(0, 160) || "no error after 20s");
  let status = "";
  for (let i = 0; i < 16; i++) {
    status = dbRead(db, `select status from agent_runs order by rowid desc limit 1`).trim();
    if (status === "llm_error") break;
    await sleep(500);
  }
  check("run fails cleanly at the llm_error terminal status", status === "llm_error", `status=${status}`);
  const histA = await (await api(`/api/v1/sessions/${encodeURIComponent(sid)}/history`, {}, token)).json();
  const userRow = (histA.history || []).some((m) => m.role === "user" && String(m.content || "").includes("hang please"));
  check("the sent message itself persisted (send not swallowed)", userRow);

  // ── Leg B: the operator compaction surface (POST /compact — the desktop
  // Compact modal's own route) through the same dead provider. The contract
  // under timeout: the summarizer's deadlines fire (provider profile deadline
  // or MANUAL_SUMMARY_TIMEOUT), the documented preview fallback produces the
  // digest, and the endpoint RETURNS with the checkpoint pinned — a
  // summarization failure can never hang or break the operator flow.
  const compactStart = Date.now();
  const compactRes = await api(`/api/v1/sessions/${encodeURIComponent(sid)}/compact`, { method: "POST" }, token);
  const compactMs = Date.now() - compactStart;
  const compactBody = await compactRes.json().catch(() => ({}));
  check("compaction endpoint returns despite the dead provider", compactRes.status === 200 && Boolean(compactBody.strategy), `HTTP ${compactRes.status} strategy=${JSON.stringify(compactBody.strategy)} in ${compactMs}ms`);
  check("compaction completes within the summarizer deadline budget", compactMs < 60000, `${compactMs}ms (deadline: profile 3s, outer 45s)`);
  let reason = "";
  let checkpoints = 0;
  for (let i = 0; i < 12 && !reason; i++) {
    reason = dbRead(db, `select coalesce(reason,'') from agent_compressed_summaries order by rowid desc limit 1`).trim();
    checkpoints = Number(dbRead(db, `select count(*) from context_checkpoints`).trim() || 0);
    if (!reason) await sleep(500);
  }
  check("compaction checkpoint recorded as operator compaction", reason === "operator" && checkpoints >= 1, `reason=${JSON.stringify(reason)} checkpoints=${checkpoints}`);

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
console.log(JSON.stringify({ drill: "provider-timeout", checks: results.length, failed }));
if (failed) { console.error("LIVE VALIDATION FAILED"); process.exit(1); }
console.log("LIVE VALIDATION PASSED");
