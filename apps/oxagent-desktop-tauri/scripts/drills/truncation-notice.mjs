#!/usr/bin/env node
// Drill: truncation notice + load-full output.
//
// A real truncation end-to-end: the fixture's "truncate please" beat runs a
// process_exec printing ~600 KB, the gateway head+tail-truncates it at the
// wire cap and spools the full text, and the persisted row must render the
// styled notice — counts lifted out of the output wall, no marker prose, no
// sentinel (it sits in the omitted middle) — and a one-click Load full
// output that fetches the spool through the session file route and surfaces
// the sentinel.
//
// Self-contained: spawns its own gateway on an isolated config (fresh DB,
// own port) and its own vite harness, tears both down. Needs the shared fake
// provider on :1234 (npm run drill:fake-provider). Evidence PNGs land in
// .oxagent/transcript-ui-evidence/c15-2026-09-22/ unless OXAGENT_EVIDENCE_DIR
// overrides.

import { spawn, execSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { chromium } from "playwright-core";

const BIN = process.env.OXAGENT_BIN || "../../target/release/oxagent";
const PROVIDER_PORT = Number(process.env.OXAGENT_PROVIDER_PORT || 1234);
const GATEWAY_PORT = Number(process.env.OXAGENT_GATEWAY_PORT || 18797);
const HARNESS_PORT = Number(process.env.OXMARK_HARNESS_PORT || 5178);
const EVIDENCE = process.env.OXAGENT_EVIDENCE_DIR
  || new URL("../../../.oxagent/transcript-ui-evidence/c15-2026-09-22/", import.meta.url).pathname;
const ROOT = new URL("../../", import.meta.url).pathname;

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const run = (cmd) => execSync(cmd, { stdio: ["ignore", "pipe", "pipe"] }).toString();

const providerUp = await fetch(`http://127.0.0.1:${PROVIDER_PORT}/v1/models`)
  .then((r) => r.ok)
  .catch(() => false);
check("fake provider is answering", providerUp, "start it: npm run drill:fake-provider");
if (!providerUp) {
  console.log(JSON.stringify({ drill: "truncation-notice", checks: results.length, failed: results.length }));
  process.exit(1);
}

const dir = mkdtempSync(join(tmpdir(), "oxagent-trunc-notice-"));
const config = join(dir, "config.toml");
run(`bash ../../scripts/make-isolated-config.sh --dir ${dir} --port ${GATEWAY_PORT} --provider-port ${PROVIDER_PORT}`);
const token = run(`grep -m1 '^token =' ${config} | sed 's/.*= *"\\(.*\\)"/\\1/'`).trim();
const GATEWAY = `http://127.0.0.1:${GATEWAY_PORT}`;
const api = (path, options = {}) =>
  fetch(`${GATEWAY}${path}`, {
    ...options,
    headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}`, ...options.headers },
  }).then(async (r) => ({ status: r.status, body: await r.json().catch(() => null) }));

let gateway = null;
let vite = null;
let browser = null;
let sid = null;
const startGateway = () => {
  gateway = spawn(BIN, ["gateway", "start", "-c", config], { stdio: ["ignore", "pipe", "pipe"] });
  let stderr = "";
  gateway.stderr.on("data", (d) => { stderr += d; });
  gateway.stderrTail = () => stderr.slice(-400);
};
const waitGateway = async () => {
  for (let i = 0; i < 60; i++) {
    const up = await fetch(`${GATEWAY}/health`).then((r) => r.ok).catch(() => false);
    if (up) return true;
    if (gateway.exitCode !== null) break;
    await sleep(250);
  }
  throw new Error(`gateway did not come up\n${gateway.stderrTail?.() || ""}`);
};

try {
  startGateway();
  await waitGateway();

  vite = spawn("npx", ["vite", "--host", "127.0.0.1", "--port", String(HARNESS_PORT), "--strictPort"], {
    cwd: ROOT,
    env: { ...process.env, OXAGENT_GATEWAY_URL: GATEWAY },
    stdio: ["ignore", "ignore", "pipe"],
  });
  let viteErr = "";
  vite.stderr.on("data", (d) => { viteErr += d; });
  let harnessUp = false;
  for (let i = 0; i < 40; i++) {
    harnessUp = await fetch(`http://127.0.0.1:${HARNESS_PORT}/`).then((r) => r.status === 200).catch(() => false);
    if (harnessUp) break;
    await sleep(250);
  }
  if (!harnessUp) throw new Error(`vite harness did not come up on :${HARNESS_PORT}\n${viteErr.slice(-500)}`);

  const created = await api("/api/v1/sessions", { method: "POST", body: JSON.stringify({ title: "truncation-notice-drill" }) });
  sid = created.body?.session_id || created.body?.id;
  check("drill session created", Boolean(sid));

  browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  await page.addInitScript((t) => {
    localStorage.setItem("oxagent.gatewayToken", t);
    localStorage.removeItem("oxagent.selectedSession");
  }, token);
  await page.goto(`http://127.0.0.1:${HARNESS_PORT}/`, { waitUntil: "domcontentloaded" });
  await page.waitForTimeout(1500);
  await page.reload({ waitUntil: "domcontentloaded" });
  await page.waitForTimeout(1500);
  await page.evaluate((id) => {
    [...document.querySelectorAll("[data-action='select-session']")].find((b) => b.dataset.session === id)?.click();
  }, sid);
  await page.waitForTimeout(800);

  await page.locator('textarea[data-input="draft"]').fill("truncate please");
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();
  // The exec floats once per prefix under the default prompt policy — the
  // approval IS part of the real surface (tool-identity's pattern).
  await page.waitForSelector(".approval-floater", { timeout: 30000 });
  await page.locator(".approval-floater button").filter({ hasText: /approve/i }).first().click();
  // The live row's evidence preview carries the activity layer's
  // counts-only marker — lifted into a notice while the run is still live.
  // The window spans the model's follow-up call, so a fast poll catches it.
  let liveNoticeSeen = false;
  try {
    await page.waitForSelector('#transcript details[data-details-key^="tool:live:"] .tc-spool-notice', { state: "attached", timeout: 25000 });
    const liveNotice = await page.evaluate(() => {
      const row = document.querySelector('#transcript details[data-details-key^="tool:live:"]');
      return {
        counts: row?.querySelector(".tc-spool-counts")?.textContent || "",
        body: row?.querySelector(".tc-output")?.textContent || "",
        button: Boolean(row?.querySelector("[data-action='load-spool-output']")),
      };
    });
    liveNoticeSeen = /chars omitted — full text when the run settles/.test(liveNotice.counts)
      && !liveNotice.body.includes("output truncated:")
      && !liveNotice.button;
    } catch {}
  check("the live preview lifts the activity marker into a counts notice", liveNoticeSeen);
  let settled = false;
  for (let i = 0; i < 90 && !settled; i++) {
    const ox = await api(`/api/v1/sessions/${sid}/oxloop`).then((r) => r.body).catch(() => null);
    settled = ox?.active_run == null && (ox?.runs?.length || 0) >= 1;
    if (!settled) await sleep(500);
  }
  check("the truncating run completed", settled);
  await page.waitForSelector("#transcript .tc-spool-notice", { state: "attached", timeout: 20000 });
  // The notice lives in the cell body — expand the row like a reader would.
  await page.locator("#transcript .tool-call:has(.tc-spool-notice) > summary").first().click();
  await page.waitForSelector("#transcript .tc-spool-notice", { state: "visible", timeout: 10000 });

  const notice = await page.evaluate(() => {
    const cell = document.querySelector("#transcript .tc-spool-notice")?.closest(".tool-call");
    const bar = cell?.querySelector(".tc-spool-notice");
    const body = cell?.querySelector(".tc-output");
    const button = bar?.querySelector("[data-action='load-spool-output']");
    return {
      counts: bar?.querySelector(".tc-spool-counts")?.textContent?.trim() || "",
      path: button?.dataset.path || "",
      callId: button?.dataset.callId || "",
      bodyText: body?.textContent || "",
      hasButton: Boolean(button),
    };
  });
  check("the notice carries the shown/omitted counts", /of [\d,]+ chars shown/.test(notice.counts) && /omitted/.test(notice.counts), notice.counts);
  check("the load button names the session spool path", /\.oxagent\/spool\//.test(notice.path), notice.path);
  check("the counts marker left the output wall", !notice.bodyText.includes("chars shown"), "counts marker still in body");
  check("the omitted middle is not in the truncated view", !notice.bodyText.includes("ox-spool-middle-sentinel"));
  mkdirSync(EVIDENCE, { recursive: true });
  await page.screenshot({ path: `${EVIDENCE}/drill-notice-before-load.png`, fullPage: false });

  await page.locator("#transcript .tc-spool-notice [data-action='load-spool-output']").click();
  await page.waitForTimeout(300);
  await page.waitForSelector("#transcript .tc-spool-loaded", { timeout: 20000 });
  const loaded = await page.evaluate(() => {
    const cell = document.querySelector("#transcript .tc-spool-notice")?.closest(".tool-call");
    return {
      loadedLine: cell?.querySelector(".tc-spool-loaded")?.textContent?.trim() || "",
      bodyText: cell?.querySelector(".tc-output")?.textContent || "",
    };
  });
  check("the load lands the omitted middle", loaded.bodyText.includes("ox-spool-middle-sentinel"), "sentinel missing after load");
  check("the loaded state replaces the button", loaded.loadedLine === "full output loaded", loaded.loadedLine);
  await page.screenshot({ path: `${EVIDENCE}/drill-notice-loaded.png`, fullPage: false });
} finally {
  if (sid) await api(`/api/v1/sessions/${sid}`, { method: "DELETE" }).catch(() => {});
  await browser?.close();
  vite?.kill();
  gateway?.kill();
  await sleep(300);
  rmSync(dir, { recursive: true, force: true });
}

const failed = results.filter((r) => !r.ok);
console.log(JSON.stringify({ drill: "truncation-notice", checks: results.length, failed: failed.length }));
if (failed.length) process.exit(1);
console.log("LIVE VALIDATION PASSED");
