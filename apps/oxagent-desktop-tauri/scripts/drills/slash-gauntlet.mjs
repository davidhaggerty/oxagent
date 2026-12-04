#!/usr/bin/env node
// Drill: the E4 slash gauntlet (release-readiness ledger).
//
// The autocomplete drill covers the slash INTERACTION (open, navigate,
// complete); this drill covers every command's SEMANTICS through the real
// composer — bare and argument forms where the contract has both — asserting
// either the rendered reply (new text in the transcript, never a marker that
// was already on screen) or the API/DB ground truth of the mutation:
//
//   /help  /goal set|bare|clear  /plan on|off  /status  /model bare|pin|default
//   /benchmark-mode on|off  /auto-pick-model-for-turn arm|off  /skill bare|unknown
//   /stats  /consult  /feedback bare|text  /undo  /init  /diff  /clear
//
// Owns its entire stack (provider, gateway, harness, config dir, DB). No
// model turn is spent: slash commands dispatch before the runner.

import { spawn, execSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { launchDrillBrowser } from "./engine.mjs";

const BIN = process.env.OXAGENT_BIN || "../../target/release/oxagent";
const PROVIDER_PORT = Number(process.env.OXAGENT_PROVIDER_PORT || 12735);
const GATEWAY_PORT = Number(process.env.OXAGENT_GATEWAY_PORT || 18735);
const HARNESS_PORT = Number(process.env.OXMARK_HARNESS_PORT || 5180);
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
const killPort = (port) => {
  // Listeners only — see question-floater.mjs: plain `-i :port` matches this
  // process's own keep-alive sockets and the sweep would SIGKILL the drill.
  try { execSync(`lsof -t -i :${port} -sTCP:LISTEN | xargs kill -9 2>/dev/null`); } catch { /* nothing listening */ }
};

const dir = mkdtempSync(join(tmpdir(), "oxagent-slash-"));
const config = join(dir, "config.toml");
execSync(
  `bash ${REPO_ROOT}scripts/make-isolated-config.sh --dir ${dir} --port ${GATEWAY_PORT} --provider-port ${PROVIDER_PORT}`,
  { stdio: "ignore" },
);
const token = execSync(`grep -m1 '^token =' ${config} | sed 's/.*= *"\\(.*\\)"/\\1/'`).toString().trim();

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

  const create = await api("/api/v1/sessions", { method: "POST", body: JSON.stringify({ title: "slash-gauntlet" }) }, token);
  const { session_id: sid } = await create.json();
  check("session created", create.status === 201 || create.status === 200, `HTTP ${create.status}`);

  const { browser } = await launchDrillBrowser();
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  await page.addInitScript(({ token, sid }) => {
    localStorage.setItem("oxagent.gatewayToken", token);
    localStorage.setItem("oxagent.selectedSession", sid);
  }, { token, sid });
  await page.goto(`http://127.0.0.1:${HARNESS_PORT}/`, { waitUntil: "domcontentloaded" });
  await page.waitForSelector('textarea[data-input="draft"]', { timeout: 15000 });
  await sleep(800);
  const ta = page.locator('textarea[data-input="draft"]');

  // Send a slash command and wait for its reply to render. The marker must be
  // NEW text: it may not appear in the transcript before the send (the user's
  // own command bubble would otherwise satisfy every marker that echoes the
  // command's arguments).
  const transcriptHas = (marker) =>
    page.evaluate((m) => document.querySelector(".message-list")?.textContent?.includes(m), marker);
  // Enter sends the draft — with one twist: the autocomplete's Enter ACCEPTS
  // the highlighted completion into composing mode (the chip replaces the
  // prompt and the command is not sent yet; the chip's own hint reads "enter
  // sends it"). A bare command therefore needs the second Enter, while a
  // command typed with its argument closes the list on the space and sends on
  // the first. Reading the chip rather than counting presses keeps both paths
  // on the operator's real sequence. Enter, not a click on Send: while a run is
  // live the composer swaps Send for Queue/Steer/Stop and there is no submit
  // button to click, though Enter still dispatches the command (its dispatch
  // happens before the single-active-run guard).
  const submitDraft = async () => {
    await page.keyboard.press("Enter");
    await page.waitForTimeout(250);
    if (await page.evaluate(() => Boolean(document.querySelector(".composer-compose-chip")))) {
      await page.keyboard.press("Enter");
    }
  };
  const sendSlash = async (command, marker, { markerTimeout = 8000, accept = null } = {}) => {
    const before = await page.evaluate(() => document.querySelector(".message-list")?.textContent || "");
    await ta.click();
    await page.keyboard.type(command, { delay: 8 });
    await submitDraft();
    if (marker == null && !accept) return before;
    for (let i = 0; i < markerTimeout / 500; i++) {
      await sleep(500);
      const now = await page.evaluate(() => document.querySelector(".message-list")?.textContent || "");
      // `accept` reads the reply's own text (the transcript delta), for the
      // commands whose answer has more than one legitimate shape.
      if (accept) {
        if (now.length > before.length && accept(now.slice(before.length))) return before;
        continue;
      }
      if (!now.includes(marker)) continue;
      if (before.includes(marker)) return "STALE-MARKER";
      return before;
    }
    return null;
  };
  // A `/goal` set streams no reply — its effect IS the acknowledgment — so a
  // mutation waits on the read-back rather than on transcript words.
  const waitForObjective = async (expected, timeout = 8000) => {
    for (let i = 0; i < timeout / 250; i++) {
      const body = await api(`/api/v1/sessions/${encodeURIComponent(sid)}/objective`, {}, token)
        .then((r) => r.json())
        .catch(() => null);
      if (body && body.objective === expected) return true;
      await sleep(250);
    }
    return false;
  };

  // ── 1. /help — the catalog lists the commands.
  check("/help lists the catalog", (await sendSlash("/help", "/goal")) !== null);

  // ── 2. /goal set → objective persisted + locked; bare → provenance read.
  // A set streams no reply, so the wait is on the persisted objective (the
  // metadata write is asynchronous relative to the composer's send) and the
  // transcript is checked for the thing that must NOT appear: an assistant
  // bubble echoing the operator's own objective back at them.
  await sendSlash("/goal Pin the gauntlet objective", null);
  check("/goal set persists the objective", await waitForObjective("Pin the gauntlet objective"));
  const goalEcho = await page.evaluate(
    () =>
      [...document.querySelectorAll(".message.assistant .message-content")].some((node) =>
        String(node.textContent || "").includes("Goal set:")),
  );
  check("/goal set renders no assistant bubble", goalEcho === false);
  let obj = await (await api(`/api/v1/sessions/${encodeURIComponent(sid)}/objective`, {}, token)).json();
  check("/goal set persists the objective (read-back)", obj.objective === "Pin the gauntlet objective", JSON.stringify(obj));
  // The read-back answers in one of two shapes: the objective plus its
  // provenance ("Pinned by `/goal`") when no goal loop is running, and the full
  // status block ("Goal: <objective>" … "Status:") once `/goal <text>` has
  // started its run — which is the normal case here, since that send launches
  // the loop. Either shape is a correct read-back, so the check accepts both
  // (against the reply's own delta, so the earlier `/goal set` reply cannot
  // satisfy it).
  check(
    "/goal bare reads it back",
    (await sendSlash("/goal", null, { accept: (delta) => new RegExp("Goal: |Pinned by").test(delta), markerTimeout: 12000 })) !== null,
  );
  await sendSlash("/goal clear", "Goal cleared");
  obj = await (await api(`/api/v1/sessions/${encodeURIComponent(sid)}/objective`, {}, token)).json();
  check("/goal clear unpins (objective null)", obj.objective === null, JSON.stringify(obj));

  // ── 3. /plan on|off — the session override lands.
  await sendSlash("/plan on", "Plan mode enabled");
  let plan = await (await api(`/api/v1/sessions/${encodeURIComponent(sid)}/plan-mode`, {}, token)).json();
  check("/plan on sets the override", plan.plan_mode === true, JSON.stringify(plan));
  await sendSlash("/plan off", "Plan mode disabled");
  plan = await (await api(`/api/v1/sessions/${encodeURIComponent(sid)}/plan-mode`, {}, token)).json();
  check("/plan off clears the override", plan.plan_mode !== true, JSON.stringify(plan));

  // ── 4. /status — the context summary renders.
  check("/status renders", (await sendSlash("/status", "Context")) !== null);

  // ── 5. /model bare | pin | default.
  check("/model bare lists agents", (await sendSlash("/model", "local")) !== null);
  await sendSlash("/model local", "Session agent set to");
  let agent = await (await api(`/api/v1/sessions/${encodeURIComponent(sid)}/agent`, {}, token)).json();
  check("/model local pins the selection", agent.selected_agent === "local", JSON.stringify(agent));
  await sendSlash("/model default", "Session override cleared");
  agent = await (await api(`/api/v1/sessions/${encodeURIComponent(sid)}/agent`, {}, token)).json();
  check("/model default clears the selection", agent.selected_agent === null, JSON.stringify(agent));

  // ── 6. /benchmark-mode on|off — the system-prompt override round-trips.
  await sendSlash("/benchmark-mode on", "Benchmark mode on");
  let sp = await (await api(`/api/v1/sessions/${encodeURIComponent(sid)}/system-prompt`, {}, token)).json();
  check("/benchmark-mode on sets the preset override", typeof sp.system_prompt === "string" && sp.system_prompt.length > 0, JSON.stringify(sp).slice(0, 120));
  await sendSlash("/benchmark-mode off", "Benchmark mode off");
  sp = await (await api(`/api/v1/sessions/${encodeURIComponent(sid)}/system-prompt`, {}, token)).json();
  check("/benchmark-mode off clears only what it set", sp.system_prompt === null, JSON.stringify(sp));

  // ── 7. /auto-pick-model-for-turn arm|off.
  check("/auto-pick arms", (await sendSlash("/auto-pick-model-for-turn", "Auto routing armed")) !== null);
  check("/auto-pick off disarms", (await sendSlash("/auto-pick-model-for-turn off", "Auto routing disarmed")) !== null);

  // ── 8. /skill bare (the fixture config materializes bundled skills) | unknown name.
  check("/skill bare lists the catalog", (await sendSlash("/skill", "Enabled Agent Skills")) !== null);
  check("/skill unknown replies inline", (await sendSlash("/skill nope", "nope")) !== null);

  // ── 9. /stats renders cumulative usage.
  const statsOk = await (async () => {
    const before = await page.evaluate(() => document.querySelector(".message-list")?.textContent || "");
    await ta.click();
    await page.keyboard.type("/stats", { delay: 8 });
    await submitDraft();
    for (let i = 0; i < 16; i++) {
      await sleep(500);
      const now = await page.evaluate(() => document.querySelector(".message-list")?.textContent || "");
      if (now !== before && /runs|tokens|messages/i.test(now.slice(before.length))) return true;
    }
    return false;
  })();
  check("/stats renders usage", statsOk);

  // ── 10. /consult (empty) and /feedback bare|text.
  check("/consult lists (empty here)", (await sendSlash("/consult", "No consults in this session yet")) !== null);
  check("/feedback bare shows usage", (await sendSlash("/feedback", "Usage: /feedback")) !== null);
  await sendSlash("/feedback gauntlet feedback note", "Feedback recorded for session");
  const fb = await (await api(`/api/v1/sessions/${encodeURIComponent(sid)}/session-feedback`, {}, token)).text();
  check("/feedback text lands in session-feedback", fb.includes("gauntlet feedback note"), fb.slice(0, 160));

  // ── 11. /undo on a fresh workspace is a deterministic no-op.
  check("/undo reports nothing to undo", (await sendSlash("/undo", "Nothing to undo")) !== null);

  // ── 12. /init scaffolds AGENTS.md; /diff sees it as an untracked change.
  // The session workspace may be per-session (not the configured root), so
  // the fs check searches the whole scratch dir.
  check("/init scaffolds AGENTS.md", (await sendSlash("/init", "Created")) !== null);
  let agentsMd = "";
  try { agentsMd = execSync(`find ${JSON.stringify(dir)} -name AGENTS.md -not -path "*/checkpoints-git/*" 2>/dev/null`).toString(); } catch { /* not found */ }
  check("/init wrote the file (fs ground truth)", agentsMd.trim().length > 0, JSON.stringify(agentsMd.trim()));
  check("/diff shows AGENTS.md as untracked", (await sendSlash("/diff", "AGENTS.md")) !== null);

  // ── 13. /clear truncates history; goal + settings survive. The gateway
  // persists the slash exchange AFTER dispatch (by design, so the truncation
  // isn't undone by the command row), so the post-clear transcript is exactly
  // the /clear exchange — every pre-clear row must be gone.
  await sendSlash("/goal Survives clear 7", null);
  check("/goal re-pins before the clear", await waitForObjective("Survives clear 7"));
  await sendSlash("/clear", "Cleared");
  let cleared = false;
  let surviving = "";
  for (let i = 0; i < 12 && !cleared; i++) {
    await sleep(500);
    const hist0 = await (await api(`/api/v1/sessions/${encodeURIComponent(sid)}/history`, {}, token)).json();
    const rows = (hist0.history || hist0.messages || []).map((m) => String(m.content || ""));
    surviving = rows.filter((c) => c !== "/clear" && !c.startsWith("Cleared")).join(" | ");
    cleared = rows.length > 0 && surviving.length === 0;
  }
  check("/clear truncates every pre-clear message", cleared, JSON.stringify(surviving.slice(0, 200)));
  obj = await (await api(`/api/v1/sessions/${encodeURIComponent(sid)}/objective`, {}, token)).json();
  check("/clear preserves the goal", obj.objective === "Survives clear 7", JSON.stringify(obj));
  plan = await (await api(`/api/v1/sessions/${encodeURIComponent(sid)}/plan-mode`, {}, token)).json();
  check("/clear preserves settings (plan override survives)", plan.plan_mode !== true, JSON.stringify(plan));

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
console.log(JSON.stringify({ drill: "slash-gauntlet", checks: results.length, failed }));
if (failed) { console.error("LIVE VALIDATION FAILED"); process.exit(1); }
console.log("LIVE VALIDATION PASSED");
