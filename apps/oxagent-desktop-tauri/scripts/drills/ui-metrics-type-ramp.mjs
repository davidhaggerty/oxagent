#!/usr/bin/env node
// Discovery probe: did the half-pixels resolve to whole pixels?
// (ui-metrics loop, .)
//
// A fractional px forces fractional glyph advances on every character; an
// integer lets the renderer use whole pixels. That is the whole case for this
// card, and it is a RENDERED claim — so this reads the computed font sizes back
// out of a real engine rather than trusting the source.
//
// The four `.cc-*` sites live in the Command Center; the iteration divider lives
// in the transcript. Anything not reachable without deeper navigation is
// reported as absent rather than guessed at. Asserts nothing: the numbers are
// the evidence.

import { spawn, execSync } from "node:child_process";
import { mkdtempSync, rmSync, mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { chromium } from "playwright-core";

const BIN = process.env.OXAGENT_BIN || "../../target/release/oxagent";
const PROVIDER_PORT = Number(process.env.OXAGENT_PROVIDER_PORT || 12799);
const GATEWAY_PORT = Number(process.env.OXAGENT_GATEWAY_PORT || 18799);
const HARNESS_PORT = Number(process.env.OXMARK_HARNESS_PORT || 5199);
const GATEWAY = `http://127.0.0.1:${GATEWAY_PORT}`;

const DRILLS = new URL(".", import.meta.url).pathname;
const APP_ROOT = new URL("../../", import.meta.url).pathname;
const REPO_ROOT = new URL("../../../../", import.meta.url).pathname;
const EVIDENCE =
  process.env.UI_METRICS_EVIDENCE_DIR ||
  join(REPO_ROOT, ".oxagent", "ui-metrics-evidence", "run-9");


const READ = `() => {
  // Walk the WHOLE rendered tree rather than hunting six selectors: the point
  // is "does anything on screen render a fractional font-size", and a named
  // list would only prove it for the surfaces that happened to be reachable.
  const fractional = [];
  let textNodes = 0;
  for (const element of document.querySelectorAll("*")) {
    const hasOwnText = [...element.childNodes].some(
      (node) => node.nodeType === 3 && node.textContent.trim().length > 0,
    );
    if (!hasOwnText) continue;
    textNodes += 1;
    const size = getComputedStyle(element).fontSize;
    if (!/^\\d+px$/.test(size)) {
      fractional.push({
        selector: element.tagName.toLowerCase() + (element.className ? "." + String(element.className).trim().split(/\\s+/).join(".") : ""),
        fontSize: size,
        sample: element.textContent.replace(/\\s+/g, " ").trim().slice(0, 26),
      });
    }
  }
  return { textNodes, fractional };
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

const dir = mkdtempSync(join(tmpdir(), "oxagent-halves-"));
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
    { method: "POST", body: JSON.stringify({ title: "type-ramp-halves" }) },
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

  await page.locator('textarea[data-input="draft"]').fill("hello there");
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();
  await page.waitForSelector(".message", { timeout: 45000 });
  await sleep(7000);

  await page.locator('[data-action="command-window"]').first().click().catch(() => {});
  await sleep(1500);

  rows = await page.evaluate((source) => new Function(`return (${source})()`)(), READ);

  await page.screenshot({ path: join(EVIDENCE, "type-ramp-command-center.png") });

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

console.log("\n=== RENDERED FONT SIZES ACROSS THE WHOLE LIVE DOM (measured, not asserted) ===");
console.log(`text-bearing elements inspected: ${rows.textNodes}`);
console.log(`fractional font sizes among them: ${rows.fractional.length}`);
for (const entry of rows.fractional) {
  console.log(`   ${entry.selector} → ${entry.fontSize}  "${entry.sample}"`);
}
console.log(`\nevidence: ${EVIDENCE}`);