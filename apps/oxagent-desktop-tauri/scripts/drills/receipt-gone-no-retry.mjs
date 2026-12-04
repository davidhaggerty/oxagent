#!/usr/bin/env node
// Drill: a receipt that is gone must not offer Retry (recovery-honesty lens).
//
// A flight receipt is an IMMUTABLE persisted artifact. `GET
// /flight-recorder/receipts/:id` answers 404 `Receipt '<id>' not found` when it
// holds no row, and nothing re-fetching that id can change that — a re-run
// mints a NEW receipt. The scorecard's task-output panel rendered Retry on every
// failure, so a receipt pruned out from under the panel offered the operator a
// button that fails identically, forever.
//
// The race is real and this drill reproduces it the way it happens: the panel
// CAPTURES a receipt id when the run listing is fetched, and retention can drop
// the row before the operator expands the task minutes later. So the drill
// removes the receipt row after the UI has the id and before the expand —
// which is exactly the window a stale listing opens. (The FK on
// `benchmark_task_runs.receipt_id` is ON DELETE SET NULL, so a sweep that
// deletes the row before the LISTING also clears the link; the surviving window
// is list-then-sweep, which is what this drill stages.)
//
// Requires the shared fake provider on :1234 (npm run drill:fake-provider).
// Owns its gateway + harness + config dir; cleans all of them up.

import { spawn, execSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { chromium } from "playwright-core";

const BIN = process.env.OXAGENT_BIN || "../../target/release/oxagent";
const PROVIDER_PORT = Number(process.env.OXAGENT_PROVIDER_PORT || 1234);
const GATEWAY_PORT = Number(process.env.OXAGENT_GATEWAY_PORT || 18793);
const HARNESS_PORT = Number(process.env.OXMARK_HARNESS_PORT || 5175);
const GATEWAY = `http://127.0.0.1:${GATEWAY_PORT}`;
const BENCH_ID = "oxmark-14";

const EVIDENCE_DIR = process.env.OXAGENT_DRILL_EVIDENCE_DIR || join(tmpdir(), "oxagent-drill-evidence");
mkdirSync(EVIDENCE_DIR, { recursive: true });

const APP_ROOT = new URL("../../", import.meta.url).pathname;
const REPO_ROOT = new URL("../../../../", import.meta.url).pathname;

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const api = (path, options = {}, tok) =>
  fetch(`${GATEWAY}${path}`, {
    ...options,
    headers: { "Content-Type": "application/json", Authorization: `Bearer ${tok}`, ...(options.headers || {}) },
  });
const sql = (query) => execSync(`sqlite3 ${DB} ${JSON.stringify(query)}`).toString().trim();

const providerUp = await fetch(`http://127.0.0.1:${PROVIDER_PORT}/v1/models`)
  .then((r) => r.ok)
  .catch(() => false);
check("fake provider is answering", providerUp, "start it: npm run drill:fake-provider");
if (!providerUp) {
  console.log(JSON.stringify({ drill: "receipt-gone-no-retry", checks: results.length, failed: results.length }));
  process.exit(1);
}

const dir = mkdtempSync(join(tmpdir(), "oxagent-receipt-"));
const config = join(dir, "config.toml");
// The gateway's sqlite file lives in the drill's own config dir.
const DB = join(dir, "memory.db");
let gateway = null;
let vite = null;
const killPort = (port) => {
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
  execSync(`bash ${REPO_ROOT}scripts/make-isolated-config.sh --dir ${dir} --port ${GATEWAY_PORT} --provider-port ${PROVIDER_PORT}`, { stdio: "ignore" });
  const token = execSync(`grep -m1 '^token =' ${config} | sed 's/.*= *"\\(.*\\)"/\\1/'`).toString().trim();
  await startGateway();
  check("isolated gateway is up", true);
  execSync(`${BIN} benchmark create --template ${BENCH_ID} -c ${config}`, { stdio: "ignore" });

  vite = spawn(join(APP_ROOT, "node_modules", ".bin", "vite"),
    ["--host", "127.0.0.1", "--port", String(HARNESS_PORT), "--strictPort"],
    {
      cwd: APP_ROOT,
      env: { ...process.env, OXAGENT_GATEWAY_URL: GATEWAY },
      stdio: ["ignore", "ignore", "pipe"],
    });
  let viteUp = false;
  for (let i = 0; i < 40 && !viteUp; i++) {
    viteUp = await fetch(`http://127.0.0.1:${HARNESS_PORT}/`).then((r) => r.ok).catch(() => false);
    await sleep(250);
  }
  check("dedicated harness is up", viteUp);
  if (!viteUp) throw new Error("vite harness did not come up");

  // A completed run against the fake provider: every task links a real receipt.
  const launched = await api(`/api/v1/benchmarks/${BENCH_ID}/runs`, {
    method: "POST",
    headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}` },
    body: JSON.stringify({ agents: ["local"] }),
  }).then((r) => r.json());
  const runId = launched?.run?.run_id;
  check("benchmark run launched", Boolean(runId), JSON.stringify(launched).slice(0, 120));
  if (!runId) throw new Error("no run id");

  let terminal = null;
  for (let i = 0; i < 120; i++) {
    terminal = sql(`SELECT status FROM benchmark_runs WHERE run_id='${runId}';`);
    if (terminal === "complete" || terminal === "partial" || terminal === "failed") break;
    await sleep(1000);
  }
  check("run reached a terminal state", ["complete", "partial", "failed"].includes(terminal), `status=${terminal}`);

  // Two task rows with receipts: one we prune, one we leave as the control.
  const receiptRows = sql(
    `SELECT task_run_id || ' ' || receipt_id FROM benchmark_task_runs WHERE run_id='${runId}' AND receipt_id IS NOT NULL LIMIT 2;`,
  ).split("\n").filter(Boolean);
  check("task rows carry receipts", receiptRows.length >= 2, `rows=${receiptRows.length}`);
  if (receiptRows.length < 2) throw new Error("need two receipted task rows to stage the race");
  const [prunedTask, prunedReceipt] = receiptRows[0].split(" ");
  const [controlTask] = receiptRows[1].split(" ");

  const browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  await page.addInitScript((tok) => localStorage.setItem("oxagent.gatewayToken", tok), token);
  await page.goto(`http://127.0.0.1:${HARNESS_PORT}/`, { waitUntil: "domcontentloaded" });
  await page.waitForSelector('[data-action="center-tab"][data-tab="benchmarks"]', { timeout: 15000 });
  await sleep(1200);

  // Open the scorecard — this is the moment the listing captures receipt ids.
  await page.locator('[data-action="center-tab"][data-tab="benchmarks"]').click();
  await sleep(900);
  await page.locator('[data-action="scorecard"]').first().click();
  let rows = 0;
  for (let i = 0; i < 40; i++) {
    rows = await page.evaluate(() => document.querySelectorAll(".task-result").length);
    if (rows > 0) break;
    await sleep(500);
  }
  check("scorecard rendered task rows", rows > 0, `rows=${rows}`);

  // The window: the listing holds the id, then retention drops the row.
  execSync(`sqlite3 ${DB} "DELETE FROM agent_flight_receipts WHERE receipt_id='${prunedReceipt}';"`);
  const goneLive = await api(`/api/v1/flight-recorder/receipts/${encodeURIComponent(prunedReceipt)}`, {}, token);
  check("the pruned receipt now 404s (the trigger)", goneLive.status === 404, `HTTP ${goneLive.status}`);

  const expand = async (taskRunId) => {
    await page.locator(`[data-action="toggle-task-expand"][data-task="${taskRunId}"]`).first().click();
  };

  // The pruned task: Retry cannot succeed, so the panel must not offer it.
  await expand(prunedTask);
  let gonePanel = null;
  for (let i = 0; i < 30; i++) {
    gonePanel = await page.evaluate((taskId) => {
      const row = document.querySelector(`[data-action="toggle-task-expand"][data-task="${taskId}"]`)?.closest(".task-result");
      const block = row?.querySelector(".task-output-error");
      return block
        ? {
            text: block.textContent.replace(/\s+/g, " ").trim().slice(0, 160),
            retries: block.querySelectorAll('[data-action="retry-receipt"]').length,
          }
        : null;
    }, prunedTask);
    if (gonePanel) break;
    await sleep(400);
  }
  check("the gone receipt surfaces an explanation", Boolean(gonePanel), "no error block rendered");
  check(
    "no dead Retry for a receipt that is gone",
    gonePanel?.retries === 0,
    `retries=${gonePanel?.retries}`,
  );
  check(
    "it states the absence rather than a generic failure",
    /no longer available/i.test(gonePanel?.text || ""),
    gonePanel?.text || "",
  );
  // Bring the panel into view first — a screenshot of the scorecard's top tells
  // a later cycle nothing about the surface this drill is about.
  await page.evaluate((taskId) => {
    const row = document.querySelector(`[data-action="toggle-task-expand"][data-task="${taskId}"]`)?.closest(".task-result");
    // The receipt panel sits BELOW a long task definition — scrolling the row
    // into view can still land above it.
    (row?.querySelector(".task-output-error") || row)?.scrollIntoView({ block: "center" });
  }, prunedTask);
  await sleep(900);
  await page.screenshot({ path: join(EVIDENCE_DIR, "receipt-gone-no-retry.png") });

  // The control: a receipt that is still there must still render its output —
  // the change classifies per receipt, it does not blanket-refuse.
  await expand(controlTask);
  let controlOutput = null;
  for (let i = 0; i < 30; i++) {
    controlOutput = await page.evaluate((taskId) => {
      const row = document.querySelector(`[data-action="toggle-task-expand"][data-task="${taskId}"]`)?.closest(".task-result");
      if (!row) return null;
      return {
        error: Boolean(row.querySelector(".task-output-error")),
        output: Boolean(row.querySelector(".task-output-body")),
      };
    }, controlTask);
    if (controlOutput?.output || controlOutput?.error) break;
    await sleep(400);
  }
  check(
    "an intact receipt still renders its output (no blanket refusal)",
    controlOutput?.output === true && !controlOutput?.error,
    JSON.stringify(controlOutput),
  );

  await browser.close();
} finally {
  gateway?.kill("SIGKILL");
  vite?.kill("SIGKILL");
  killPort(GATEWAY_PORT);
  killPort(HARNESS_PORT);
  await sleep(300);
  rmSync(dir, { recursive: true, force: true });
}

const failed = results.filter((r) => !r.ok).length;
console.log(JSON.stringify({ drill: "receipt-gone-no-retry", checks: results.length, failed }));
if (failed) { console.error("LIVE VALIDATION FAILED"); process.exit(1); }
console.log("LIVE VALIDATION PASSED");