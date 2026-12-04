#!/usr/bin/env node
// Drill: the E2 tool-looping spiral,
// closed by the fixture's "failloop please" mode.
//
// A stuck model re-issues the SAME failing tool call; the OxLoop
// repeated-tool-failure tripwire must nudge it (bounded by the recovery
// route's max_invocations) and the run must terminate with a summary — not
// spiral to the iteration cap. The fixture re-issues an identical failing
// `read` every turn and, per the nudge's own instruction ("stop retrying and
// summarize"), wraps up the moment the nudge lands in its messages.
//
// Ground truth (drill-owned DB): the `oxloop.repeated_tool_failure.nudge`
// event fired, bounded by the nudge budget, and the run reached `completed`.
//
// Owns its entire stack (provider, gateway, harness, config dir, DB).

import { spawn, execSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { chromium } from "playwright-core";

const BIN = process.env.OXAGENT_BIN || "../../target/release/oxagent";
const PROVIDER_PORT = Number(process.env.OXAGENT_PROVIDER_PORT || 12736);
const GATEWAY_PORT = Number(process.env.OXAGENT_GATEWAY_PORT || 18736);
const HARNESS_PORT = Number(process.env.OXMARK_HARNESS_PORT || 5181);
const GATEWAY = `http://127.0.0.1:${GATEWAY_PORT}`;

const DRILLS = new URL(".", import.meta.url).pathname;
const APP_ROOT = new URL("../../", import.meta.url).pathname;
const REPO_ROOT = new URL("../../../../", import.meta.url).pathname;

const WRAP_UP = "Stopped retrying: the same read kept failing";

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

const dir = mkdtempSync(join(tmpdir(), "oxagent-failloop-"));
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

  const create = await api("/api/v1/sessions", { method: "POST", body: JSON.stringify({ title: "failloop-drill" }) }, token);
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

  // ── 1. Start the spiral through the GUI. The fixture fails identically
  // every turn; the run must break out via the tripwire, not spin to the cap.
  const ta = page.locator('textarea[data-input="draft"]');
  await ta.click();
  await page.keyboard.type("failloop please: try to read the missing file", { delay: 15 });
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();

  // ── 1b. C7: the tripwire's nudge must be VISIBLE in the DOM, not just a
  // SQLite row — the reducer folds the oxloop frame into the strip's held
  // label. Tight poll: the label latches on the nudge frame and clears on
  // the wrap-up's first content delta.
  let heldLabel = "";
  let lastStrip = "";
  for (let i = 0; i < 200 && !heldLabel; i++) {
    const raw = await page.evaluate(() => document.querySelector(".run-activity")?.textContent || "");
    if (raw && raw !== lastStrip) lastStrip = raw;
    if (raw.includes("held: repeated tool failure")) heldLabel = raw;
    if (!heldLabel) await sleep(150);
  }
  check(
    "nudge visible in the strip (DOM, not just DB)",
    heldLabel.includes("held: repeated tool failure"),
    `held=${JSON.stringify(heldLabel.slice(0, 80))} lastStrip=${JSON.stringify(lastStrip.slice(0, 80))}`,
  );

  // ── 2. The fixture's nudge-obedient wrap-up must render — the loop ended
  // in prose, not in the iteration cap.
  let wrapped = false;
  for (let i = 0; i < 60 && !wrapped; i++) {
    await sleep(500);
    wrapped = await page.evaluate((m) => document.querySelector(".message-list")?.textContent?.includes(m), WRAP_UP);
  }
  check("run wraps up with the summary prose (loop broken)", wrapped);

  // ── 3. DB ground truth: the tripwire fired, within budget, and the run
  // completed. agent_run_events is written by the runner itself.
  let nudges = 0;
  for (let i = 0; i < 10; i++) {
    nudges = Number(dbRead(db, `select count(*) from agent_run_events where name='oxloop.repeated_tool_failure.nudge'`).trim() || 0);
    if (nudges > 0) break;
    await sleep(500);
  }
  check("repeated-tool-failure nudge fired (agent_run_events)", nudges >= 1, `nudges=${nudges}`);
  check("nudge count bounded by the recovery budget", nudges >= 1 && nudges <= 2, `nudges=${nudges}`);
  // The run finalizes (status flip + final-row persist) after the last token
  // renders — poll for the terminal state instead of snapshotting.
  let status = "";
  let lastContent = "";
  for (let i = 0; i < 20; i++) {
    status = dbRead(db, `select status from agent_runs order by rowid desc limit 1`).trim();
    if (status === "completed") {
      const finalRow = await (await api(`/api/v1/sessions/${encodeURIComponent(sid)}/history`, {}, token)).json();
      const rows = (finalRow.history || []);
      const lastAssistant = [...rows].reverse().find((m) => m.role === "assistant");
      lastContent = String(lastAssistant?.content || "");
      if (lastContent.includes(WRAP_UP)) break;
    }
    await sleep(500);
  }
  check("run reached terminal 'completed'", status === "completed", `status=${status}`);
  check("final transcript row is the summary prose (DB ground truth)", lastContent.includes(WRAP_UP), JSON.stringify(lastContent.slice(0, 80)));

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
console.log(JSON.stringify({ drill: "tool-loop-spiral", checks: results.length, failed }));
if (failed) { console.error("LIVE VALIDATION FAILED"); process.exit(1); }
console.log("LIVE VALIDATION PASSED");
