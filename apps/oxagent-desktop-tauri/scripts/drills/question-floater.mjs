#!/usr/bin/env node
// Drill: the question tool's answer surface (release-readiness qa P1).
//
// The question tool models its ask as an approval (tool_name="question") so
// the desktop floater renders the full question, option buttons, and a
// free-text input. The P1 bug class: the answer wire must carry what the
// operator actually said — the tool reads `resolved_by` as the answer and
// reports "Operator answered: <answer>" (or "Operator approved." for a bare
// approve). This drill drives both answer paths through the real GUI:
//
//   1. Spawns its own fake provider + gateway (release binary) + vite harness.
//   2. Sends "question please" — asserts the floater renders the question,
//      both option buttons, AND the free-text input (the bug was "no input").
//   3. Types a custom answer, clicks "Send answer", and asserts the typed
//      words land verbatim in the tool-result history row (DB ground truth)
//      and in `agent_command_approvals.resolved_by`.
//   4. Asks again, answers by clicking the "PostgreSQL" option button, and
//      asserts the chosen label lands the same way.
//   2b. Folds the stack and unfolds it: the cards leave the plane, the capsule
//      keeps saying what is waiting, and the half-typed answer survives.
//
// Owns its entire stack (provider, gateway, harness, config dir, DB); cleans
// all of it up. Fully hermetic — no shared fixture required. Runs on the shared
// engine chooser (engine.mjs), so the rendering parity lane is
// `--engine=webkit`.

import { spawn, execSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { drillEngine, launchDrillBrowser } from "./engine.mjs";

const BIN = process.env.OXAGENT_BIN || "../../target/release/oxagent";
const PROVIDER_PORT = Number(process.env.OXAGENT_PROVIDER_PORT || 12733);
const GATEWAY_PORT = Number(process.env.OXAGENT_GATEWAY_PORT || 18733);
const HARNESS_PORT = Number(process.env.OXMARK_HARNESS_PORT || 5178);
const GATEWAY = `http://127.0.0.1:${GATEWAY_PORT}`;
const DRILLS = new URL(".", import.meta.url).pathname;
const APP_ROOT = new URL("../../", import.meta.url).pathname;
const REPO_ROOT = new URL("../../../../", import.meta.url).pathname;

const TYPED_ANSWER = "DuckDB for the edge, SQLite keeps the tests";
const OPTION_ANSWER = "PostgreSQL";
const QUESTION_TEXT = "Which database should the service use?";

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

const dir = mkdtempSync(join(tmpdir(), "oxagent-question-"));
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
// The engine this run drives, resolved once and reported in the verdict — the
// DOM-heavy set runs chromium AND webkit, and a lane that never ran must not
// read as a pass.
let engine = drillEngine();
// Whether OUR spawn won each port. A failed spawn (EADDRINUSE) means another
// process owns the port — the cleanup sweep must not kill it (observed live:
// with OXAGENT_PROVIDER_PORT exported per the shared-fixture env contract,
// the unconditionally-killed port was the shared fixture's fake provider).
let providerUp = false;
let gatewayUp = false;
let viteUp = false;
const killPort = (port) => {
  // Listeners only: plain `-i :port` also matches this process's own
  // keep-alive client sockets to the gateway, and the sweep would SIGKILL
  // the drill itself before the verdict prints (exit 137).
  try { execSync(`lsof -t -i :${port} -sTCP:LISTEN | xargs kill -9 2>/dev/null`); } catch { /* nothing listening */ }
};

try {
  // ── 1. Own provider + gateway + harness (fully hermetic stack).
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

  const create = await api("/api/v1/sessions", { method: "POST", body: JSON.stringify({ title: "question-drill" }) }, token);
  const { session_id: sid } = await create.json();
  check("session created", create.status === 201 || create.status === 200, `HTTP ${create.status}`);

  // ── 2. Ask through the GUI; the question floater must render its full
  // answer surface: question text + option buttons + the free-text input
  // (the P1 bug class was a floater with no input at all).
  // The shared engine chooser, so this drill's lane is picked the same way as
  // the drills that launch through lib.mjs — the rendering parity gate needs
  // `--engine=webkit` to be one flag here too.
  const { browser } = await launchDrillBrowser({ engine });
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
  await page.keyboard.type("question please: pick the database", { delay: 15 });
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();

  await page.waitForSelector(".approval-floater--question", { timeout: 25000 });
  const surface = await page.evaluate(() => ({
    text: document.querySelector(".approval-floater-question-text")?.textContent?.trim() || "",
    options: [...document.querySelectorAll(".approval-question-option .approval-question-option-label")].map((n) => n.textContent.trim()),
    input: Boolean(document.querySelector("input[data-question-answer]")),
  }));
  check("floater renders the question text", surface.text === QUESTION_TEXT, JSON.stringify(surface.text));
  check("floater renders both option buttons", surface.options.join(",") === "PostgreSQL,SQLite", JSON.stringify(surface.options));
  check("floater renders the free-text answer input", surface.input, "input[data-question-answer] missing");

  // ── 2b. The fold. The stack overlays the transcript by design, so the bar is
  // the only way to read what the question is about without answering it first.
  // Folding must take the cards off the plane and leave the capsule saying what
  // is waiting — and it must NOT cost a half-typed answer (the cards stay in the
  // DOM and only CSS hides them).
  await page.fill("input[data-question-answer]", TYPED_ANSWER);
  const stackState = () => page.evaluate(() => {
    const box = (el) => {
      const r = el.getBoundingClientRect();
      return { top: Math.round(r.top), bottom: Math.round(r.bottom), h: Math.round(r.height) };
    };
    const stack = document.querySelector(".approval-floater-stack");
    const bar = document.querySelector(".approval-floater-stack-bar");
    const cards = [...document.querySelectorAll(".approval-floater")];
    return {
      stack: box(stack),
      bar: bar ? box(bar) : null,
      expanded: bar?.getAttribute("aria-expanded") ?? null,
      label: bar?.textContent?.trim() ?? "",
      cards: cards.length,
      cardsOnPlane: cards.filter((card) => card.getBoundingClientRect().height > 0).length,
      firstCardTop: cards[0] ? Math.round(cards[0].getBoundingClientRect().top) : null,
      answer: document.querySelector("input[data-question-answer]")?.value ?? null,
    };
  });

  const openState = await stackState();
  check("the fold bar renders as the stack's header", Boolean(openState.bar) && openState.bar.h > 0 && openState.bar.bottom <= openState.firstCardTop + 1, JSON.stringify(openState));
  check("the bar starts expanded with the card on the plane", openState.expanded === "true" && openState.cardsOnPlane === 1, JSON.stringify(openState));

  await page.locator(".approval-floater-stack-bar").click();
  await sleep(400);
  const foldedState = await stackState();
  check("folding takes the card off the plane", foldedState.cardsOnPlane === 0, JSON.stringify(foldedState));
  check("folding shrinks the stack to the capsule", foldedState.stack.h < openState.stack.h / 2, `${foldedState.stack.h} vs ${openState.stack.h}`);
  check("the capsule stays and says what is waiting", Boolean(foldedState.bar) && foldedState.bar.h > 0 && foldedState.expanded === "false" && /1 decision waiting/.test(foldedState.label), JSON.stringify(foldedState));
  check("the half-typed answer survives the fold", foldedState.answer === TYPED_ANSWER, JSON.stringify(foldedState.answer));

  await page.locator(".approval-floater-stack-bar").click();
  await sleep(400);
  const backState = await stackState();
  check("expanding brings the card back", backState.cardsOnPlane === 1 && backState.expanded === "true", JSON.stringify(backState));
  check("the answer survives the fold round trip", backState.answer === TYPED_ANSWER, JSON.stringify(backState.answer));

  // ── 3. Typed-answer path: the operator's own words must ride the wire.
  await page.fill("input[data-question-answer]", TYPED_ANSWER);
  await page.locator('.approval-floater--question button.primary[data-action="resolve-oxloop"]').click();

  const typedLanded = await (async () => {
    for (let i = 0; i < 30; i++) {
      await sleep(500);
      const hist = await api(`/api/v1/sessions/${encodeURIComponent(sid)}/history`, {}, token);
      const rows = (await hist.json()).history || [];
      if (rows.some((m) => String(m.content || "").includes(`Operator answered: ${TYPED_ANSWER}`))) return true;
    }
    return false;
  })();
  check("typed answer lands verbatim in the tool result (DB ground truth)", typedLanded);
  const typedRow = dbRead(db, `select coalesce(resolved_by,'') || '|' || status from agent_command_approvals where tool_name='question' order by rowid desc limit 1`);
  check("approval row records the typed answer in resolved_by", typedRow === `${TYPED_ANSWER}|approved`, JSON.stringify(typedRow));

  // ── 4. Option-click path: the chosen label must ride the wire the same
  // way. A second user message re-arms the question beat (last=user again).
  // Wait for the first (resolved) floater to detach first so the count check
  // below can only match the fresh card.
  await page.waitForSelector(".approval-floater--question", { state: "detached", timeout: 15000 });
  await ta.click();
  await page.keyboard.type("question please: decide again", { delay: 15 });
  await page.locator('form[data-form="send-message"] button[type="submit"]').click();
  await page.waitForSelector(".approval-floater--question", { timeout: 25000 });
  const second = await page.evaluate(() => document.querySelectorAll(".approval-floater--question").length);
  check("second ask renders exactly one fresh floater", second === 1, String(second));
  await page.locator('.approval-question-option[data-answer="PostgreSQL"]').click();

  const optionLanded = await (async () => {
    for (let i = 0; i < 30; i++) {
      await sleep(500);
      const hist = await api(`/api/v1/sessions/${encodeURIComponent(sid)}/history`, {}, token);
      const rows = (await hist.json()).history || [];
      const answers = rows.filter((m) => String(m.content || "").startsWith("Operator answered:")).map((m) => m.content);
      if (answers.some((c) => c === `Operator answered: ${OPTION_ANSWER}`)) return true;
    }
    return false;
  })();
  check("option label lands verbatim in the tool result (DB ground truth)", optionLanded);
  const optionRow = dbRead(db, `select coalesce(resolved_by,'') from agent_command_approvals where tool_name='question' order by rowid desc limit 1`);
  check("approval row records the option label in resolved_by", optionRow === OPTION_ANSWER, JSON.stringify(optionRow));

  // The run must wrap up after the answer (no re-ask spiral).
  const wrappedUp = await (async () => {
    for (let i = 0; i < 24; i++) {
      await sleep(500);
      const hist = await api(`/api/v1/sessions/${encodeURIComponent(sid)}/history`, {}, token);
      const rows = (await hist.json()).history || [];
      const last = rows[rows.length - 1];
      if (last && last.role === "assistant" && String(last.content || "").length > 0) return String(last.content).slice(0, 80);
    }
    return null;
  })();
  check("run wraps up with assistant prose after the answer", Boolean(wrappedUp), wrappedUp || "no final prose");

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
console.log(JSON.stringify({ drill: "question-floater", engine, checks: results.length, failed }));
if (failed) { console.error("LIVE VALIDATION FAILED"); process.exit(1); }
console.log("LIVE VALIDATION PASSED");
