#!/usr/bin/env node
// Drill: a run the app stopped itself must not read as an error (calm-hierarchy
// lens).
//
// The desktop shell replaces any gateway it did not start, so relaunching,
// updating, or rebuilding the app stops whatever run that gateway was driving.
// At the next startup `recover_interrupted_agent_runs` finalizes those runs as
// `interrupted` with the diagnostic "Run interrupted by shutdown" — which the
// banner keys on (`interruptedByRestart`). The run really did die, but the
// operator did not cause it and cannot "resume" it: the button re-sends the
// message from scratch.
//
// This drill reproduces the real journey end to end:
//
//   1. Own gateway (release binary, isolated config) + own vite harness.
//   2. Send a long-running message ("slow" makes the fake provider stream for
//      many seconds) and wait for the run to be LIVE.
//   3. SIGKILL the gateway — the shape the shell's bounded SIGTERM escalates
//      to, and the one that leaves the run `running` for startup to finalize
//      — then restart it.
//   4. Ground truth: the startup sweep stamped the run `interrupted` with the
//      restart diagnostic (asserted against the API, not the DOM).
//   5. Reload the app and assert the surface: ONE quiet notice naming the
//      cause, and NO Resume/Retry/Continue demanding a decision.
//   6. Re-check in light theme, then retire it with Dismiss.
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
const GATEWAY_PORT = Number(process.env.OXAGENT_GATEWAY_PORT || 18794);
const HARNESS_PORT = Number(process.env.OXMARK_HARNESS_PORT || 5176);
const GATEWAY = `http://127.0.0.1:${GATEWAY_PORT}`;
const MESSAGE = "slow restart-interrupt drill: stream for a while so the run is live when the gateway stops";
const RESTART_DIAGNOSTIC = "Run interrupted by shutdown";

// Screenshots land beside the drill so a later cycle can compare the surface
// across view states without re-deriving it.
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

// ── 0. Preconditions: fake provider answering; port actually free.
const providerUp = await fetch(`http://127.0.0.1:${PROVIDER_PORT}/v1/models`)
  .then((r) => r.ok)
  .catch(() => false);
check("fake provider is answering", providerUp, "start it: npm run drill:fake-provider");
if (!providerUp) {
  console.log(JSON.stringify({ drill: "restart-interrupt-notice", checks: results.length, failed: results.length }));
  process.exit(1);
}

const dir = mkdtempSync(join(tmpdir(), "oxagent-restart-"));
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
// The abrupt stop, deliberately NOT graceful. A graceful SIGTERM finalizes the
// in-flight run as `cancelled` (a nominal ending the banner hides), so the
// restart diagnostic the banner keys on only appears when the run is left
// `running` for the startup sweep to finalize — the shell's SIGKILL escalation
// after its bounded SIGTERM, a crash, or a force-quit. That is the real shape
// of the problem: the app killed its own run without finalizing it.
const killGatewayAbruptly = async () => {
  if (!gateway) return;
  const exited = new Promise((resolve) => gateway.once("exit", resolve));
  gateway.kill("SIGKILL");
  await Promise.race([exited, sleep(6000)]);
  gateway = null;
  await sleep(500);
};

// The newest run record for the session — the app's own source for the banner.
const newestRun = async (sid) => {
  const res = await api(`/api/v1/sessions/${encodeURIComponent(sid)}/oxloop`, {}, token);
  if (!res.ok) return null;
  const body = await res.json().catch(() => null);
  return body?.runs?.[0] || null;
};

// What the operator is looking at: the banner's tone, and whether it asks for
// a decision.
const bannerState = () => ({
  notices: document.querySelectorAll(".run-banner--notice").length,
  banners: document.querySelectorAll(".run-banner").length,
  decisions: document.querySelectorAll('.run-banner [data-action="retry-stream"], .run-banner [data-action="continue-stream"]').length,
  text: document.querySelector(".run-banner__message")?.textContent?.replace(/\s+/g, " ").trim().slice(0, 200) || null,
  dismiss: document.querySelectorAll('.run-banner [data-action="dismiss-run-banner"]').length,
});

try {
  // ── 1. Own gateway + own vite harness (proxy target fixed at server start).
  await startGateway();
  check("isolated gateway is up", true);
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

  const create = await api("/api/v1/sessions", { method: "POST", body: JSON.stringify({ title: "restart-interrupt-drill" }) }, token);
  const { session_id: sid } = await create.json();
  check("session created", create.status === 201 || create.status === 200, `HTTP ${create.status}`);

  const browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  await page.addInitScript(({ token: tok, sid: sessionId }) => {
    localStorage.setItem("oxagent.gatewayToken", tok);
    localStorage.setItem("oxagent.selectedSession", sessionId);
  }, { token, sid });
  await page.goto(`http://127.0.0.1:${HARNESS_PORT}/`, { waitUntil: "domcontentloaded" });
  await page.waitForSelector('textarea[data-input="draft"]', { timeout: 15000 });
  await sleep(800);
  const ta = page.locator('textarea[data-input="draft"]');
  await ta.click();
  await page.keyboard.type(MESSAGE, { delay: 10 });

  // ── 2. Send, then wait until the run is genuinely LIVE (API ground truth —
  // not the DOM, so a stalled UI can't fake a running journey).
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();
  let liveRun = null;
  for (let i = 0; i < 40; i++) {
    liveRun = await newestRun(sid);
    if (liveRun?.status === "running") break;
    await sleep(250);
  }
  check("run is live before the gateway stops", liveRun?.status === "running", `status=${liveRun?.status}`);

  // ── 3. The shell's own stop path when the bounded SIGTERM escalates.
  await killGatewayAbruptly();
  check("gateway stopped without finalizing its run", !(await fetch(`${GATEWAY}/health`).then(() => true).catch(() => false)));
  await startGateway();
  check("gateway restarted", true);

  // ── 4. Ground truth: the startup sweep stamped the orphaned run.
  let stamped = null;
  for (let i = 0; i < 40; i++) {
    stamped = await newestRun(sid);
    if (stamped?.status === "interrupted") break;
    await sleep(250);
  }
  check(
    "startup sweep marked the orphaned run interrupted",
    stamped?.status === "interrupted",
    `status=${stamped?.status}`,
  );
  check(
    "the run carries the restart diagnostic the banner keys on",
    String(stamped?.error || "").includes(RESTART_DIAGNOSTIC),
    `error=${JSON.stringify(stamped?.error)}`,
  );

  // ── 5. The surface. Reload so the banner is derived from the run record,
  // exactly as it is on a cold open of the thread.
  await page.reload({ waitUntil: "domcontentloaded" });
  await page.waitForSelector('textarea[data-input="draft"]', { timeout: 15000 });
  let state = null;
  for (let i = 0; i < 30; i++) {
    state = await page.evaluate(bannerState);
    if (state.banners > 0) break;
    await sleep(300);
  }
  check("the interruption surfaces at all", state.banners === 1, `banners=${state.banners}`);
  check(
    "no decision demanded for a stop the app caused itself",
    state.decisions === 0,
    `resume/retry/continue=${state.decisions}`,
  );
  check("it is a quiet notice, not a warn-toned error", state.notices === 1, `notice=${state.notices}`);
  check("the cause is named in the visible copy", /gateway restarted/i.test(state.text || ""), state.text || "no banner text");
  check("the operator can still retire it", state.dismiss === 1, `dismiss=${state.dismiss}`);
  // Same settle as the light leg: the first frames after the banner mounts can
  // catch the entry transition mid-flight, which reads as a placement bug.
  await sleep(900);
  await page.screenshot({ path: join(EVIDENCE_DIR, "restart-interrupt-notice-dark.png") });

  // ── 6. Cross-view-state: light theme must read the same way.
  await page.evaluate(() => localStorage.setItem("oxagent.theme", "light"));
  await page.reload({ waitUntil: "domcontentloaded" });
  await page.waitForSelector('textarea[data-input="draft"]', { timeout: 15000 });
  let lightState = null;
  for (let i = 0; i < 30; i++) {
    lightState = await page.evaluate(bannerState);
    if (lightState.banners > 0) break;
    await sleep(300);
  }
  check(
    "one quiet notice in light theme too (cross-view-state)",
    lightState.notices === 1 && lightState.decisions === 0,
    `notice=${lightState.notices} decisions=${lightState.decisions}`,
  );
  // The theme swap cross-fades; screenshot after it settles or the artifact
  // catches a half-faded frame and proves nothing.
  await sleep(900);
  await page.screenshot({ path: join(EVIDENCE_DIR, "restart-interrupt-notice-light.png") });

  // Retiring it must actually retire it across a re-render.
  await page.evaluate(() => document.querySelector('[data-action="dismiss-run-banner"]')?.click());
  await sleep(400);
  await page.reload({ waitUntil: "domcontentloaded" });
  await page.waitForSelector('textarea[data-input="draft"]', { timeout: 15000 });
  await sleep(1200);
  const settled = await page.evaluate(bannerState);
  check("dismissal survives a reload (no resurrection)", settled.banners === 0, `banners=${settled.banners}`);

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
console.log(JSON.stringify({ drill: "restart-interrupt-notice", checks: results.length, failed }));
if (failed) { console.error("LIVE VALIDATION FAILED"); process.exit(1); }
console.log("LIVE VALIDATION PASSED");