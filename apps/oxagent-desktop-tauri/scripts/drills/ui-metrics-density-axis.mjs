#!/usr/bin/env node
// Discovery probe: does the density axis resolve the same pixels it always did?
// (ui-metrics loop, .)
//
// Change is a SPELLING change: inside the `[data-density]` blocks,
// six spacing values moved from bare px to the ladder token that holds the same
// number (`gap: 8px` → `var(--space-4)`, and so on). So the acceptance test is
// not "does it look fine" — it is "are the computed pixels identical".
//
// This sends a real message so genuine `.message` elements exist, then reads
// the computed cascade under BOTH densities and prints it. Asserts nothing:
// the numbers are the evidence, and a probe that fails because a bubble is
// 14px off teaches nothing.

import { spawn, execSync } from "node:child_process";
import { mkdtempSync, rmSync, mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { chromium } from "playwright-core";

const BIN = process.env.OXAGENT_BIN || "../../target/release/oxagent";
const PROVIDER_PORT = Number(process.env.OXAGENT_PROVIDER_PORT || 12797);
const GATEWAY_PORT = Number(process.env.OXAGENT_GATEWAY_PORT || 18797);
const HARNESS_PORT = Number(process.env.OXMARK_HARNESS_PORT || 5197);
const GATEWAY = `http://127.0.0.1:${GATEWAY_PORT}`;

const DRILLS = new URL(".", import.meta.url).pathname;
const APP_ROOT = new URL("../../", import.meta.url).pathname;
const REPO_ROOT = new URL("../../../../", import.meta.url).pathname;
const EVIDENCE =
  process.env.UI_METRICS_EVIDENCE_DIR ||
  join(REPO_ROOT, ".oxagent", "ui-metrics-evidence", "run-5");

const DENSITIES = ["terminal", "classic"];

// Exactly the six declarations this cycle converted, read from the live
// cascade. `raw` is the declared value as authored; the rest is what the
// browser resolved, which is the only thing that proves a rename is inert.
const READ = `() => {
  const styleOf = (selector, props) => {
    const element = document.querySelector(selector);
    if (!element) return { absent: true };
    const style = getComputedStyle(element);
    const out = {};
    for (const prop of props) out[prop] = style[prop];
    const rect = element.getBoundingClientRect();
    out.height = Number(rect.height.toFixed(2));
    return out;
  };
  return {
    messageList: styleOf(".message-list", ["gap"]),
    message: styleOf(".message", ["gap", "paddingTop", "paddingLeft", "paddingRight", "borderRadius"]),
    messageContent: styleOf(".message-content", ["marginTop"]),
    messageActions: styleOf(".message-actions", ["marginTop"]),
    composer: styleOf(".composer", ["gap", "paddingTop"]),
    composerTextarea: styleOf(".composer textarea", ["minHeight"]),
  };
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

const dir = mkdtempSync(join(tmpdir(), "oxagent-density-"));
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

const readings = [];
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
    { method: "POST", body: JSON.stringify({ title: "density-vocabulary" }) },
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

  // A real exchange, so real .message elements exist to measure.
  const draft = page.locator('textarea[data-input="draft"]');
  await draft.click();
  await draft.fill("say hi");
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();
  await page.waitForSelector(".message", { timeout: 45000 });
  await sleep(6000);

  for (const density of DENSITIES) {
    await page.evaluate((value) => {
      document.documentElement.dataset.density = value;
    }, density);
    await sleep(700);
    const reading = await page.evaluate(
      (source) => new Function(`return ${source}`)()(),
      READ,
    );
    readings.push({ density, ...reading });
    await page.screenshot({ path: join(EVIDENCE, `density-${density}.png`) });
  }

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

console.log("\n=== DENSITY AXIS, COMPUTED (measured, not asserted) ===");
for (const reading of readings) {
  console.log(`\n[${reading.density}]`);
  for (const [region, values] of Object.entries(reading)) {
    if (region === "density") continue;
    console.log(`   ${region}: ${JSON.stringify(values)}`);
  }
}
console.log(`\nevidence: ${EVIDENCE}`);