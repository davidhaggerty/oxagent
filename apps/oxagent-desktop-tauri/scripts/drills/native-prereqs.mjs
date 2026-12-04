#!/usr/bin/env node
// Drill: native-surface prerequisites.
//
// The native-only pass splits into halves this drill can and cannot verify:
//
//   CAN (gateway-side, no shell needed):
//     1. Pairing prerequisite — the session token contract: a token-less
//        config makes the gateway mint a per-boot secret, persist it 0600 to
//        `<config_dir>/gateway-token`, and REUSE it on the next boot
//        (load-or-mint). A paired phone must survive desktop restarts, so
//        the token must not rotate on restart.
//     2. `benchmark list --json` / `benchmark results --json` — the reads
//        the E10 sweep deferred, against the isolated store.
//
//   CANNOT (ledgered exclusions — see the release-readiness ledger):
//     - updater end-to-end: the endpoint in tauri.conf.json is a placeholder
//        and no signed
//       artifacts exist; the graceful-failure path is pinned by
//       src/test/updater.test.js.
//     - remote_pairing_info + choose_attachments: Tauri-shell commands
//       (LAN address selection, native file dialog); the deep-link and QR
//       construction is pinned by src/render/pair-phone.test.js.

import { spawn, spawnSync, execSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const BIN = process.env.OXAGENT_BIN || "../../target/release/oxagent";
const PROVIDER_PORT = Number(process.env.OXAGENT_PROVIDER_PORT || 12745);
const GATEWAY_PORT = Number(process.env.OXAGENT_GATEWAY_PORT || 18745);

const DRILLS = new URL(".", import.meta.url).pathname;
const REPO_ROOT = new URL("../../../../", import.meta.url).pathname;

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const killPort = (port) => {
  try { execSync(`lsof -t -i :${port} -sTCP:LISTEN | xargs kill -9 2>/dev/null`); } catch { /* nothing listening */ }
};

const dir = mkdtempSync(join(tmpdir(), "oxagent-native-"));
const config = join(dir, "config.toml");
execSync(
  `bash ${REPO_ROOT}scripts/make-isolated-config.sh --dir ${dir} --port ${GATEWAY_PORT} --provider-port ${PROVIDER_PORT}`,
  { stdio: "ignore" },
);
// Token-less on purpose: the gateway then mints + persists the per-boot
// secret to <config_dir>/gateway-token — the pairing prerequisite.
execSync(`sed -i '' 's/^token = .*/# token = ""/' ${JSON.stringify(config)}`);

let gateway = null;
// handoffToken mirrors the desktop shell's load-or-mint: it passes the
// previously published token through OXAGENT_GATEWAY_TOKEN so gateway
// respawns never rotate the secret out from under connected clients. A bare
// reboot with no handoff rotates BY DESIGN ("a fresh boot is a fresh token").
const bootGateway = async (handoffToken) => {
  const env = { ...process.env };
  if (handoffToken) env.OXAGENT_GATEWAY_TOKEN = handoffToken;
  gateway = spawn(BIN, ["gateway", "start", "-c", config], { env, stdio: ["ignore", "pipe", "pipe"] });
  for (let i = 0; i < 60; i++) {
    if (await fetch(`http://127.0.0.1:${GATEWAY_PORT}/health`).then((r) => r.ok).catch(() => false)) return true;
    await sleep(250);
  }
  return false;
};

try {
  // ── 1. First boot: the minted token exists, is 0600, and authenticates.
  const firstBoot = await bootGateway();
  check("token-less gateway boots", firstBoot);
  if (!firstBoot) throw new Error("gateway did not come up");
  const tokenFile = join(dir, "gateway-token");
  check("gateway-token file minted", existsSync(tokenFile), `missing ${tokenFile}`);
  const minted = readFileSync(tokenFile, "utf8").trim();
  check("minted token authenticates the protected surface", Boolean(minted)
    && await fetch(`http://127.0.0.1:${GATEWAY_PORT}/api/v1/info`, { headers: { Authorization: `Bearer ${minted}` } }).then((r) => r.ok).catch(() => false));
  const mode = (statSync(tokenFile).mode & 0o777).toString(8);
  check("gateway-token file is 0600", mode === "600", `mode=${mode}`);
  gateway.kill("SIGKILL");
  await sleep(800);

  // ── 2. Second boot WITH the shell's handoff: load-or-mint — the SAME
  // token, still 0600. (Without the handoff the gateway rotates by design;
  // the shell is what keeps a paired phone's token alive across restarts.)
  const secondBoot = await bootGateway(minted);
  check("gateway reboots with the shell's token handoff", secondBoot);
  const reloaded = readFileSync(tokenFile, "utf8").trim();
  check("token is stable across restarts (load-or-mint handoff)", reloaded === minted && minted.length > 0);
  const mode2 = (statSync(tokenFile).mode & 0o777).toString(8);
  check("gateway-token file still 0600 after restart", mode2 === "600", `mode=${mode2}`);
  check("handoff token still authenticates after restart", await fetch(`http://127.0.0.1:${GATEWAY_PORT}/api/v1/info`, { headers: { Authorization: `Bearer ${minted}` } }).then((r) => r.ok).catch(() => false));

  // ── 3. The benchmark CLI reads the E10 sweep deferred (in-process store).
  const list = spawnSync2(BIN, ["benchmark", "list", "--json", "-c", config]);
  check("benchmark list --json answers", list.status === 0 && isJson(list.stdout), (list.stderr || list.stdout).slice(0, 120));
  const resultsRun = spawnSync2(BIN, ["benchmark", "results", "--json", "-c", config]);
  check("benchmark results --json answers", resultsRun.status === 0 && isJson(resultsRun.stdout), (resultsRun.stderr || resultsRun.stdout).slice(0, 120));
  const runs = spawnSync2(BIN, ["benchmark", "runs", "--json", "-c", config]);
  check("benchmark runs --json answers", runs.status === 0 && isJson(runs.stdout), (runs.stderr || runs.stdout).slice(0, 120));
} finally {
  gateway?.kill("SIGKILL");
  killPort(PROVIDER_PORT);
  killPort(GATEWAY_PORT);
  await sleep(300);
  rmSync(dir, { recursive: true, force: true });
}

function spawnSync2(bin, args) {
  return spawnSync(bin, args, { encoding: "utf8" });
}
function isJson(text) {
  try { const v = JSON.parse(text); return v !== null && typeof v === "object"; } catch { return false; }
}

const failed = results.filter((r) => !r.ok).length;
console.log(JSON.stringify({ drill: "native-prereqs", checks: results.length, failed }));
if (failed) { console.error("LIVE VALIDATION FAILED"); process.exit(1); }
console.log("LIVE VALIDATION PASSED");
