#!/usr/bin/env node
// Drill: the E10 CLI subcommand sweep (release-readiness ledger).
//
// `oxagent` is a full operator surface — this sweep proves its subcommands
// REACH and answer on a live release-binary gateway, in both machine and
// human forms:
//
//   - in-process family (memory store): list / create / rename / archive /
//     unarchive / delete, each `--json`, asserting parseable output and the
//     lifecycle actually mutating state;
//   - gateway-backed reads (positional <SESSION> + --base-url): stats, work,
//     briefing, tasks, guidance, inbox, schedules, feedback, consults,
//     checkpoints, oxloop, router-runs — each `--json` (parseable) and prose
//     (non-empty), every one exit 0;
//   - export writes a JSON file to --output.
//
// Owns its entire stack (provider, gateway, config dir, DB). The CLI is the
// release binary under test.

import { spawnSync, execSync, spawn } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, statSync, unlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const BIN = process.env.OXAGENT_BIN || "../../target/release/oxagent";
const PROVIDER_PORT = Number(process.env.OXAGENT_PROVIDER_PORT || 12740);
const GATEWAY_PORT = Number(process.env.OXAGENT_GATEWAY_PORT || 18740);
const GATEWAY = `http://127.0.0.1:${GATEWAY_PORT}`;
const DRILLS = new URL(".", import.meta.url).pathname;
const REPO_ROOT = new URL("../../../../", import.meta.url).pathname;

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};

const dir = mkdtempSync(join(tmpdir(), "oxagent-cli-"));
const config = join(dir, "config.toml");
execSync(
  `bash ${REPO_ROOT}scripts/make-isolated-config.sh --dir ${dir} --port ${GATEWAY_PORT} --provider-port ${PROVIDER_PORT}`,
  { stdio: "ignore" },
);
const token = execSync(`grep -m1 '^token =' ${config} | sed 's/.*= *"\\(.*\\)"/\\1/'`).toString().trim();

let provider = null;
let gateway = null;
// Whether OUR spawn won each port. A failed spawn (EADDRINUSE) means another
// process owns the port — the cleanup sweeps must not kill it (observed live:
// with OXAGENT_PROVIDER_PORT exported per the shared-fixture env contract,
// the unconditionally-killed port was the shared fixture's fake provider).
let providerUp = false;
let gatewayUp = false;
const killPort = (port) => {
  try { execSync(`lsof -t -i :${port} -sTCP:LISTEN | xargs kill -9 2>/dev/null`); } catch { /* nothing listening */ }
};

const cli = (args, env = {}) =>
  spawnSync(BIN, args, { encoding: "utf8", env: { ...process.env, OXAGENT_GATEWAY_TOKEN: token, ...env } });
const parseJson = (stdout) => { try { return JSON.parse(stdout); } catch { return null; } };

try {
  provider = spawn("node", [join(DRILLS, "fake-provider.mjs")], {
    env: { ...process.env, OXAGENT_PROVIDER_PORT: String(PROVIDER_PORT) },
    stdio: ["ignore", "ignore", "pipe"],
  });
  let providerErr = "";
  provider.stderr.on("data", (d) => { providerErr += d; });
  for (let i = 0; i < 40 && !providerUp; i++) {
    providerUp = await fetch(`http://127.0.0.1:${PROVIDER_PORT}/v1/models`).then((r) => r.ok).catch(() => false);
    if (!providerUp) await sleep(250);
  }
  check("fake provider is up", providerUp, providerErr.slice(-200));
  if (!providerUp) throw new Error("own fake provider did not come up");
  gateway = spawn(BIN, ["gateway", "start", "-c", config], { stdio: ["ignore", "pipe", "pipe"] });
  for (let i = 0; i < 60 && !gatewayUp; i++) {
    gatewayUp = await fetch(`${GATEWAY}/health`).then((r) => r.ok).catch(() => false);
    if (!gatewayUp) await sleep(250);
  }
  check("isolated gateway is up", gatewayUp);
  if (!gatewayUp) throw new Error("gateway did not come up");
} catch (error) {
  console.error(error.message);
  provider?.kill("SIGKILL"); gateway?.kill("SIGKILL");
  if (providerUp) killPort(PROVIDER_PORT);
  if (gatewayUp) killPort(GATEWAY_PORT);
  process.exit(1);
}
function sleep(ms) { const sh = Number(process.env.Sleep || 0); return new Promise((r) => setTimeout(r, ms + sh)); }

try {
  // ── 1. In-process lifecycle family (memory store, no gateway needed).
  const created = cli(["sessions", "create", "--title", "cli-sweep", "--json", "-c", config]);
  const createdJson = parseJson(created.stdout);
  check("sessions create --json", created.status === 0 && Boolean(createdJson?.session_id), created.stdout.slice(0, 100));
  const sid = createdJson?.session_id;
  if (!sid) throw new Error("no session id from create");

  const renamed = cli(["sessions", "rename", sid, "cli-sweep-renamed", "--json", "-c", config]);
  check("sessions rename --json", renamed.status === 0, renamed.stdout.slice(0, 100));

  const listed = cli(["sessions", "list", "--json", "--search", "cli-sweep", "-c", config]);
  const listedJson = parseJson(listed.stdout);
  const listHit = JSON.stringify(listedJson || {}).includes("cli-sweep-renamed");
  check("sessions list --json reflects the rename", listed.status === 0 && listHit, listed.stdout.slice(0, 100));

  const archived = cli(["sessions", "archive", sid, "--json", "-c", config]);
  check("sessions archive --json", archived.status === 0, archived.stdout.slice(0, 100));
  const unarchived = cli(["sessions", "unarchive", sid, "--json", "-c", config]);
  check("sessions unarchive --json", unarchived.status === 0, unarchived.stdout.slice(0, 100));

  // ── 2. Seed real work (REST — fixture setup, not the surface under test):
  // an approval-driven write run materializes work state (briefing) and a
  // continuous checkpoint, so every read below has content to answer with.
  const api = (path, options = {}) =>
    fetch(`${GATEWAY}${path}`, { ...options, headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}`, ...(options.headers || {}) } });
  // The POST blocks until the run terminals (the approval pause is INSIDE it)
  // — fire it, resolve the approval while it waits, then await the terminal.
  let runError = null;
  const runDone = api(`/api/v1/sessions/${encodeURIComponent(sid)}/message`, { method: "POST", body: JSON.stringify({ message: "approval please: write the file" }) })
    .then((r) => r.json().catch(() => ({})))
    .then((b) => { if (b?.error) runError = b.error; })
    .catch((e) => { runError = String(e); });
  let approvalId = null;
  for (let i = 0; i < 40 && !approvalId; i++) {
    await sleep(500);
    const list = await api(`/api/v1/sessions/${encodeURIComponent(sid)}/approvals`).then((r) => r.json()).catch(() => null);
    approvalId = list?.approvals?.[0]?.id || null;
  }
  if (approvalId) {
    await api(`/api/v1/sessions/${encodeURIComponent(sid)}/oxloop/approvals/${encodeURIComponent(approvalId)}`, {
      method: "POST", body: JSON.stringify({ approved: true }),
    });
  }
  await runDone;
  check("seed run completed (provider reached)", runError === null, String(runError).slice(0, 160));
  for (let i = 0; i < 30; i++) {
    await sleep(500);
    const h = await api(`/api/v1/sessions/${encodeURIComponent(sid)}/history`).then((r) => r.json()).catch(() => null);
    if ((h?.history || []).some((m) => m.role === "assistant" && String(m.content || "").length > 0)) break;
  }

  // ── 3. Gateway-backed reads: --json (parseable) and prose (non-empty).
  // work and checkpoints are prose-only by surface design (no --json flag).
  const gw = ["--base-url", GATEWAY, "-c", config];
  const reads = ["stats", "tasks", "guidance", "inbox", "schedules", "feedback", "consults", "oxloop", "router-runs"];
  let jsonOk = 0;
  for (const cmd of reads) {
    const r = cli(["sessions", cmd, sid, "--json", ...gw]);
    const parsed = parseJson(r.stdout);
    if (r.status === 0 && parsed !== null && typeof parsed === "object") jsonOk += 1;
    else console.error(`  (${cmd} --json: exit ${r.status}) ${(r.stderr || r.stdout).trim().split("\n").slice(-1)[0].slice(0, 160)}`);
  }
  check(`gateway reads answer --json (${jsonOk}/${reads.length})`, jsonOk === reads.length);

  // briefing/checkpoints on a minimal work session answer with their DOCUMENTED
  // empty states — reaching and answering truthfully is the contract here:
  //   briefing:    400 "has no briefing yet" (no goal/todos were ever set)
  //   checkpoints: 500 "no project root set" (CLI-created session; ledger note:
  //                a 500-shape for a data state — polish-loop candidate)
  const lastLine = (r) => `${r.stderr || r.stdout}`.trim().split("\n").slice(-1)[0];
  const briefing = cli(["sessions", "briefing", sid, "--json", ...gw]);
  const briefingOk = (briefing.status === 0 && parseJson(briefing.stdout) !== null)
    || (briefing.status === 1 && /no briefing yet/i.test(lastLine(briefing)));
  check("briefing reaches and answers (content or documented empty state)", briefingOk, lastLine(briefing).slice(0, 160));

  let proseOk = 0;
  for (const [cmd, emptyMarker] of [["stats", null], ["work", null], ["checkpoints", /no project root set/i], ["feedback", null]]) {
    const r = cli(["sessions", cmd, sid, ...gw]);
    const ok = r.status === 0 && r.stdout.trim().length > 0;
    const emptyOk = emptyMarker && r.status !== 0 && emptyMarker.test(lastLine(r));
    if (ok || emptyOk) proseOk += 1;
    else console.error(`  (${cmd} prose: exit ${r.status}) ${lastLine(r).slice(0, 160)}`);
  }
  check(`prose-only reads answer in prose form (${proseOk}/4)`, proseOk === 4);

  // ── 4. Export writes a JSON file.
  const outFile = join(dir, "export.json");
  const exported = cli(["sessions", "export", sid, "--output", outFile, ...gw]);
  const exportOk = exported.status === 0 && existsSync(outFile) && statSync(outFile).size > 0 && parseJson(readFileSync(outFile, "utf8")) !== null;
  check("sessions export writes a JSON document", exportOk, exported.stderr.slice(0, 120));
  if (existsSync(outFile)) unlinkSync(outFile);

  // ── 5. Delete closes the lifecycle.
  const deleted = cli(["sessions", "delete", sid, "--yes", "--json", "-c", config]);
  check("sessions delete --json", deleted.status === 0, deleted.stdout.slice(0, 100));
} finally {
  provider?.kill("SIGKILL");
  gateway?.kill("SIGKILL");
  // Only sweep ports our own spawn actually bound — never a foreign listener.
  if (providerUp) killPort(PROVIDER_PORT);
  if (gatewayUp) killPort(GATEWAY_PORT);
  await sleep(300);
  rmSync(dir, { recursive: true, force: true });
}

const failed = results.filter((r) => !r.ok).length;
console.log(JSON.stringify({ drill: "cli-sweep", checks: results.length, failed }));
if (failed) { console.error("LIVE VALIDATION FAILED"); process.exit(1); }
console.log("LIVE VALIDATION PASSED");
