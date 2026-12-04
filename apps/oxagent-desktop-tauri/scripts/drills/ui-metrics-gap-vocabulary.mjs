#!/usr/bin/env node
// Discovery probe: did the 5px/7px gap class actually move, and by how much?
// (ui-metrics loop, .)
//
// Unlike –6, this card CHANGES PIXELS: 35 gap declarations moved to
// `--space-3`, so 5px→6px and 7px→6px. A green build says nothing about
// whether that reads better or worse, so this reads the computed gaps back out
// of a real engine and screenshots the surfaces.
//
// Only surfaces that are actually on screen are measured; anything not reachable
// without navigating is reported as absent rather than guessed at. Asserts
// nothing — the numbers are the evidence.

import { spawn, execSync } from "node:child_process";
import { mkdtempSync, rmSync, mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { chromium } from "playwright-core";

const BIN = process.env.OXAGENT_BIN || "../../target/release/oxagent";
const PROVIDER_PORT = Number(process.env.OXAGENT_PROVIDER_PORT || 12798);
const GATEWAY_PORT = Number(process.env.OXAGENT_GATEWAY_PORT || 18798);
const HARNESS_PORT = Number(process.env.OXMARK_HARNESS_PORT || 5198);
const GATEWAY = `http://127.0.0.1:${GATEWAY_PORT}`;

const DRILLS = new URL(".", import.meta.url).pathname;
const APP_ROOT = new URL("../../", import.meta.url).pathname;
const REPO_ROOT = new URL("../../../../", import.meta.url).pathname;
const EVIDENCE =
  process.env.UI_METRICS_EVIDENCE_DIR ||
  join(REPO_ROOT, ".oxagent", "ui-metrics-evidence", "run-7");

// The selectors this cycle converted that are reachable from a booted chat.
const WATCHED = [
  ".cc-card",
  ".cc-card-title",
  ".cc-card-controls",
  ".panel-title",
  ".tool-call > summary",
  ".reasoning-trace summary",
  ".task-result-list",
  ".task-result-copy",
  ".message-attachments",
  ".composer-menu > summary",
  ".model-picker",
  ".check",
  ".progress-chip",
  ".sidebar-tool",
];

const READ = `(selectors) => {
  const rows = [];
  for (const selector of selectors) {
    const element = document.querySelector(selector);
    if (!element) {
      rows.push({ selector, gap: "absent" });
      continue;
    }
    const style = getComputedStyle(element);
    const gap = style.rowGap === style.columnGap
      ? style.rowGap
      : style.rowGap + "/" + style.columnGap;
    rows.push({ selector, gap });
  }
  return rows;
}`;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const api = (path, options = {}, token) =>
  fetch(`${GATEWAY}${path}`, {
    ...options,
    headers: {
      "Content-Type": "application/json",
      Authorization: `Bearer ${token}`,
      ...(options.headers || {}),
    },
  });
const killPort = (port) => {
  try {
    execSync(`lsof -t -i :${port} -sTCP:LISTEN | xargs kill -9 2>/dev/null`);
  } catch {
    /* nothing listening */
  }
};

const dir = mkdtempSync(join(tmpdir(), "oxagent-gaps-"));
const config = join(dir, "config.toml");
execSync(
  `bash ${REPO_ROOT}scripts/make-isolated-config.sh --dir ${dir} --port ${GATEWAY_PORT} --provider-port ${PROVIDER_PORT}`,
  { stdio: "ignore" },
);
const token = execSync(`grep -m1 '^token =' ${config} | sed 's/.*= *"\\(.*\\)"/\\1/'`)
  .toString()
  .trim();

let provider = null;
let gateway = null;
let vite = null;
let providerUp = false;
let gatewayUp = false;
let viteUp = false;
let rows = [];

try {
  mkdirSync(EVIDENCE, { recursive: true });

  provider = spawn("node", [join(DRILLS, "fake-provider.mjs")], {
    env: { ...process.env, OXAGENT_PROVIDER_PORT: String(PROVIDER_PORT) },
    stdio: ["ignore", "ignore", "pipe"],
  });
  for (let i = 0; i < 40 && !providerUp; i += 1) {
    providerUp = await fetch(`http://127.0.0.1:${PROVIDER_PORT}/v1/models`)
      .then((r) => r.ok)
      .catch(() => false);
    await sleep(250);
  }
  if (!providerUp) throw new Error("fake provider did not come up");

  gateway = spawn(BIN, ["gateway", "start", "-c", config], { stdio: ["ignore", "pipe", "pipe"] });
  let gatewayErr = "";
  gateway.stderr.on("data", (d) => {
    gatewayErr += d;
  });
  for (let i = 0; i < 60 && !gatewayUp; i += 1) {
    gatewayUp = await fetch(`${GATEWAY}/health`)
      .then((r) => r.ok)
      .catch(() => false);
    await sleep(250);
  }
  if (!gatewayUp) throw new Error(`gateway did not come up: ${gatewayErr.slice(-400)}`);

  vite = spawn(
    join(APP_ROOT, "node_modules", ".bin", "vite"),
    ["--host", "127.0.0.1", "--port", String(HARNESS_PORT), "--strictPort"],
    {
      cwd: APP_ROOT,
      env: { ...process.env, OXAGENT_GATEWAY_URL: GATEWAY },
      stdio: ["ignore", "ignore", "pipe"],
    },
  );
  for (let i = 0; i < 40 && !viteUp; i += 1) {
    viteUp = await fetch(`http://127.0.0.1:${HARNESS_PORT}/`)
      .then((r) => r.ok)
      .catch(() => false);
    await sleep(250);
  }
  if (!viteUp) throw new Error("vite harness did not come up");

  const create = await api(
    "/api/v1/sessions",
    { method: "POST", body: JSON.stringify({ title: "gap-vocabulary" }) },
    token,
  );
  const { session_id: sid } = await create.json();

  const browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  await page.addInitScript(
    ({ token: drillToken, sessionId }) => {
      localStorage.setItem("oxagent.gatewayToken", drillToken);
      localStorage.setItem("oxagent.selectedSession", sessionId);
    },
    { token, sid },
  );
  await page.goto(`http://127.0.0.1:${HARNESS_PORT}/`, { waitUntil: "domcontentloaded" });
  await page.waitForSelector('textarea[data-input="draft"]', { timeout: 15000 });
  await sleep(1000);

  // A real exchange so tool rows and reasoning summaries exist.
  await page.locator('textarea[data-input="draft"]').fill("run a tool call please");
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();
  await page.waitForSelector(".message", { timeout: 45000 });
  await sleep(8000);

  // Open the Command Center: the densest cluster of converted gaps.
  await page.locator('[data-action="command-window"]').first().click().catch(() => {});
  await sleep(1200);

  rows = await page.evaluate(
    ([source, selectors]) => new Function(`return ${source}`)()(selectors),
    [READ, WATCHED],
  );

  await page.screenshot({ path: join(EVIDENCE, "gap-command-center.png") });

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

console.log("\n=== CONVERTED GAP SITES, COMPUTED (measured, not asserted) ===");
console.log("selector | computed gap");
for (const row of rows) {
  console.log(`${row.selector} | ${row.gap}`);
}
const measured = rows.filter((row) => row.gap !== "absent");
console.log(`\n${measured.length}/${rows.length} watched surfaces were on screen`);
console.log(`evidence: ${EVIDENCE}`);