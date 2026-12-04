#!/usr/bin/env node
// Drill: summary-only lifecycle rows.
//
// The stopped shape needs a run that dies BETWEEN a tool call and its result
// — the orphan this loop's renderer used to dress up as a settled success.
// The walk produces that state for real: a held MCP fixture call
// ("mcp please slow", the delay_ms hold) is mid-flight when the
// gateway is SIGKILLed; the restart's startup recovery marks the run
// interrupted and the call's result never lands. The reloaded app must then
// render the orphan as a STATIC summary-only row — the `stopped` note, no
// chevron, no settled-success glyph, no empty-body placeholder — while a
// fresh completed call still renders as an expandable details row.
//
// Self-contained: spawns its own gateway on an isolated config (fresh DB,
// own port), its own vite harness targeting it, and tears both down. Needs
// the shared fake provider on :1234 (npm run drill:fake-provider). Fails
// loudly on any assertion miss. Evidence PNGs land in
// .oxagent/transcript-ui-evidence/c14-2026-09-22/ unless
// OXAGENT_EVIDENCE_DIR overrides.

import { spawn, execSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { chromium } from "playwright-core";

const BIN = process.env.OXAGENT_BIN || "../../target/release/oxagent";
const PROVIDER_PORT = Number(process.env.OXAGENT_PROVIDER_PORT || 1234);
const GATEWAY_PORT = Number(process.env.OXAGENT_GATEWAY_PORT || 18796);
const HARNESS_PORT = Number(process.env.OXMARK_HARNESS_PORT || 5177);
const EVIDENCE = process.env.OXAGENT_EVIDENCE_DIR
  || new URL("../../../.oxagent/transcript-ui-evidence/c14-2026-09-22/", import.meta.url).pathname;
const ROOT = new URL("../../", import.meta.url).pathname;

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const run = (cmd) => execSync(cmd, { stdio: ["ignore", "pipe", "pipe"] }).toString();

// The fake provider must be answering — the gateway's Local profile targets it.
const providerUp = await fetch(`http://127.0.0.1:${PROVIDER_PORT}/v1/models`)
  .then((r) => r.ok)
  .catch(() => false);
check("fake provider is answering", providerUp, "start it: npm run drill:fake-provider");
if (!providerUp) {
  console.log(JSON.stringify({ drill: "transcript-stopped-orphan", checks: results.length, failed: results.length }));
  process.exit(1);
}

const dir = mkdtempSync(join(tmpdir(), "oxagent-stopped-orphan-"));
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
const waitGateway = async (label) => {
  for (let i = 0; i < 60; i++) {
    const up = await fetch(`${GATEWAY}/health`).then((r) => r.ok).catch(() => false);
    if (up) return true;
    if (gateway.exitCode !== null) break;
    await sleep(250);
  }
  throw new Error(`gateway did not come up (${label})\n${gateway.stderrTail?.() || ""}`);
};

try {
  startGateway();
  await waitGateway("first boot");

  // Dedicated harness whose proxy targets THIS drill's gateway.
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

  const created = await api("/api/v1/sessions", { method: "POST", body: JSON.stringify({ title: "stopped-orphan-drill" }) });
  sid = created.body?.session_id || created.body?.id;
  check("drill session created", Boolean(sid), JSON.stringify(created.body).slice(0, 120));

  browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  await page.addInitScript((t) => {
    localStorage.setItem("oxagent.gatewayToken", t);
    localStorage.removeItem("oxagent.selectedSession");
  }, token);
  await page.goto(`http://127.0.0.1:${HARNESS_PORT}/`, { waitUntil: "domcontentloaded" });
  await page.waitForTimeout(1500);
  // The sidebar renders from the boot-time session list — reload so the
  // created thread exists to select (the standard pause-resume pattern).
  await page.reload({ waitUntil: "domcontentloaded" });
  await page.waitForTimeout(1500);
  await page.evaluate((id) => {
    [...document.querySelectorAll("[data-action='select-session']")].find((b) => b.dataset.session === id)?.click();
  }, sid);
  await page.waitForTimeout(800);

  // ── Control beat FIRST: a completed MCP call whose row is expandable. The
  //    post-restart sample then asserts BOTH shapes in one transcript. (The
  //    reverse order heals the orphan: the next run's request builder pairs
  //    the leaked call with a synthetic result, so the static row would turn
  //    back into a normal one — the stopped shape is the witness window
  //    between the crash and the next turn.)
  await page.locator('textarea[data-input="draft"]').fill("mcp please");
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();
  let controlSettled = false;
  for (let i = 0; i < 60 && !controlSettled; i++) {
    const ox = await api(`/api/v1/sessions/${sid}/oxloop`).then((r) => r.body).catch(() => null);
    controlSettled = ox?.active_run == null && (ox?.runs?.length || 0) >= 1;
    if (!controlSettled) await sleep(500);
  }
  check("the control MCP call completed", controlSettled);

  // ── The kill beat: a held MCP call, murdered mid-flight. The wait counts
  //    live rows so a stale row from the control turn's finalize window can
  //    never stand in for the NEW call — the kill must land mid-hold.
  const baselineKeys = await page.evaluate(() =>
    [...document.querySelectorAll('#transcript details[data-details-key^="tool:live:"]')]
      .map((el) => el.dataset.detailsKey));
  await page.locator('textarea[data-input="draft"]').fill("mcp please slow");
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();
  // Key-SET difference, not a count: the control turn's live row can sit in
  // its finalize window at baseline time and fold a beat later — a count
  // predicate races that fold and never fires. A NEW key is the new call.
  await page.waitForFunction(
    (keys) => [...document.querySelectorAll('#transcript details[data-details-key^="tool:live:"]')]
      .some((el) => !keys.includes(el.dataset.detailsKey)),
    baselineKeys,
    { timeout: 30000 },
  );
  const liveRow = await page.evaluate(() => {
    const rows = [...document.querySelectorAll('#transcript details[data-details-key^="tool:live:"]')];
    const el = rows[rows.length - 1];
    return { key: el?.dataset.detailsKey || "", label: el?.querySelector(".tc-verb")?.textContent?.trim() || "" };
  });
  check("the MCP call is streaming as a live row", Boolean(liveRow.key) && /MCP/.test(liveRow.label), JSON.stringify(liveRow));

  gateway.kill("SIGKILL");
  await sleep(500);

  startGateway();
  await waitGateway("restart after SIGKILL");

  // Fresh app boot against the restarted gateway; the interrupted run's
  // history now carries the call WITHOUT its result — the orphan.
  await page.goto(`http://127.0.0.1:${HARNESS_PORT}/`, { waitUntil: "domcontentloaded" });
  await page.waitForTimeout(2000);
  await page.evaluate((id) => {
    [...document.querySelectorAll("[data-action='select-session']")].find((b) => b.dataset.session === id)?.click();
  }, sid);
  await page.waitForSelector("#transcript .tool-call", { timeout: 20000 });
  await page.waitForTimeout(800);


  const stopped = await page.evaluate(() => {
    const cell = document.querySelector("#transcript .tool-call--static");
    if (!cell) return null;
    return {
      stopped: cell.classList.contains("tool-call--stopped"),
      note: cell.querySelector(".tc-stopped-note")?.textContent?.trim() || "",
      tooltip: cell.querySelector(".tc-stopped-note")?.getAttribute("title") || "",
      tag: cell.tagName,
      nestedDetails: Boolean(cell.querySelector("details")),
      okGlyph: Boolean(cell.querySelector(".tc-ok")),
      emptyBody: cell.textContent.includes("no output recorded"),
      diffStat: Boolean(cell.querySelector(".tc-diff-stat")),
      label: cell.querySelector(".tc-verb")?.textContent?.replace(/\s+/g, " ").trim() || "",
    };
  });
  check("the orphaned call renders as a static stopped row", Boolean(stopped), JSON.stringify(stopped));
  check("the stopped row names the abnormal terminal with its tooltip",
    stopped?.stopped && stopped.note === "stopped" && stopped.tooltip.includes("run ended"),
    JSON.stringify(stopped));
  check("the stopped row offers no chevron and no settled-success shape",
    stopped?.tag === "DIV" && !stopped.nestedDetails && !stopped.okGlyph && !stopped.emptyBody,
    JSON.stringify(stopped));
  check("the stopped row keeps its MCP identity", /MCP · drill · ping/.test(stopped?.label || ""), stopped?.label);
  check("the stopped row carries no diff estimate", !stopped?.diffStat, JSON.stringify(stopped));

  mkdirSync(EVIDENCE, { recursive: true });
  await page.screenshot({ path: `${EVIDENCE}/drill-stopped-orphan.png`, fullPage: false });

  // ── The completed call from before the crash still renders as an
  //    expandable details row — the static shape is lifecycle-scoped.
  const control = await page.evaluate(() => {
    const cells = [...document.querySelectorAll("#transcript .tool-call")];
    return {
      total: cells.length,
      staticRows: cells.filter((c) => c.classList.contains("tool-call--static")).length,
      expandable: cells.filter((c) => c.tagName === "DETAILS").length,
    };
  });
  check("a completed call in the same transcript stays an expandable row",
    control.expandable >= 1 && control.staticRows === 1,
    JSON.stringify(control));
  await page.screenshot({ path: `${EVIDENCE}/drill-stopped-with-control.png`, fullPage: false });
} finally {
  if (sid) await api(`/api/v1/sessions/${sid}`, { method: "DELETE" }).catch(() => {});
  await browser?.close();
  vite?.kill();
  gateway?.kill();
  await sleep(300);
  rmSync(dir, { recursive: true, force: true });
}

const failed = results.filter((r) => !r.ok);
console.log(JSON.stringify({ drill: "transcript-stopped-orphan", checks: results.length, failed: failed.length }));
if (failed.length) process.exit(1);
console.log("LIVE VALIDATION PASSED");
