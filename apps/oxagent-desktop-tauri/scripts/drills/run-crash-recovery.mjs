#!/usr/bin/env node
// Drill: benchmark-run crash recovery (error/recovery lens).
//
// A gateway crash mid-benchmark-run must not strand the run: startup
// recovery re-queues interrupted runs and the scheduler resumes them. This
// drill simulates the crash deterministically:
//   1. Spawns its own gateway on an isolated config (fresh DB, own port).
//   2. Launches an oxmark-14 run, then SIGSTOPs the gateway mid-evaluation
//      (freeze) and asserts the run is persisted as NOT complete.
//   3. SIGKILLs the frozen gateway (no graceful shutdown, no finalization).
//   4. Restarts the gateway and asserts the recovery log re-queues the run,
//      and the run finishes with every cell evaluated — never stuck.
//
// Requires the shared fake provider on :1234 (npm run drill:fake-provider).
// Owns its own gateway + config dir; cleans both up. Fails loudly on any
// assertion miss.

import { spawn, execSync } from "node:child_process";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const BIN = process.env.OXAGENT_BIN || "../../target/release/oxagent";
const PROVIDER_PORT = Number(process.env.OXAGENT_PROVIDER_PORT || 1234);
const GATEWAY_PORT = Number(process.env.OXAGENT_GATEWAY_PORT || 18795);
const GATEWAY_HOST = `127.0.0.1:${GATEWAY_PORT}`;

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};

const run = (cmd) => execSync(cmd, { stdio: ["ignore", "pipe", "pipe"] }).toString();
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// Fake provider must be answering.
const providerUp = await fetch(`http://127.0.0.1:${PROVIDER_PORT}/v1/models`)
  .then((r) => r.ok)
  .catch(() => false);
check("fake provider is answering", providerUp, `start it: npm run drill:fake-provider`);

if (!providerUp) {
  console.log(JSON.stringify({ drill: "run-crash-recovery", checks: results.length, failed: results.length }));
  process.exit(1);
}

const dir = mkdtempSync(join(tmpdir(), "oxagent-crash-"));
const config = join(dir, "config.toml");
// Derive the isolated config via the shared generator (same as CI/drills).
run(`bash ../../scripts/make-isolated-config.sh --dir ${dir} --port ${GATEWAY_PORT} --provider-port ${PROVIDER_PORT}`);
// Anchor on the uncommented `token = ` line: an unanchored grep matched the
// "# No token set: …" comment prose first and extracted garbage, so every
// POST below 401'd (the drill could never pass).
const token = run(`grep -m1 '^token =' ${config} | sed 's/.*= *"\\(.*\\)"/\\1/'`).trim();

let gateway = null;
const startGateway = async () => {
  gateway = spawn(BIN, ["gateway", "start", "-c", config], { stdio: ["ignore", "pipe", "pipe"] });
  let stderr = "";
  gateway.stderr.on("data", (d) => { stderr += d; });
  for (let i = 0; i < 40; i++) {
    const up = await fetch(`http://127.0.0.1:${GATEWAY_PORT}/health`).then((r) => r.ok).catch(() => false);
    if (up) return stderr;
    await sleep(250);
  }
  throw new Error(`gateway did not come up on :${GATEWAY_PORT}\n${stderr.slice(-400)}`);
};

const gatewayPid = () => {
  try {
    return Number(execSync(`lsof -i :${GATEWAY_PORT} -sTCP:LISTEN -t`).toString().trim());
  } catch {
    return null;
  }
};

const runStatus = () =>
  run(`sqlite3 ${join(dir, "memory.db")} "SELECT status FROM benchmark_runs ORDER BY rowid DESC LIMIT 1;"`).trim();

const cellCount = (status) => {
  const out = run(`sqlite3 ${join(dir, "memory.db")} "SELECT COUNT(*) FROM benchmark_task_runs WHERE run_id=(SELECT run_id FROM benchmark_runs ORDER BY rowid DESC LIMIT 1) AND status='${status}';"`);
  return Number(out.trim());
};

try {
  await startGateway();
  check("isolated gateway is up", true);

  run(`${BIN} benchmark create --template oxmark-14 -c ${config} > /dev/null 2>&1`);

  // Freeze the gateway mid-evaluation. Two timing hazards shaped this block:
  // a fixed sleep raced the CLI's launch latency under load (row not yet
  // written at freeze → every downstream assert starved), and polling for a
  // queued/running status raced the run's own completion — against the fake
  // provider a whole run finishes in ~1-2s, and under suite load the poll
  // interval can step right over that window. The deterministic shape: run
  // the CLI in the FOREGROUND — it exits immediately after the run is
  // enqueued (row persisted) — then SIGSTOP straight away; evaluation is
  // still warming up at that point. If the freeze still lands too late (run
  // already terminal), relaunch — bounded.
  let frozenStatus = "";
  let frozenPid = null;
  for (let attempt = 0; attempt < 3 && !frozenPid; attempt++) {
    // Launch via a direct POST, not the CLI: without --background the CLI
    // probes the gateway with a 1s timeout and silently falls back to
    // IN-PROCESS execution when the probe loses a race (under suite load) —
    // the row then lands only when the CLI's own run finishes, and the freeze
    // asserts starve. The drill's subject is the gateway's persistence and
    // recovery, and the POST returns only after the queued row commits.
    const launched = await fetch(`http://${GATEWAY_HOST}/api/v1/benchmarks/oxmark-14/runs`, {
      method: "POST",
      headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}` },
      body: JSON.stringify({ agents: ["local"] }),
    }).then((r) => r.json()).catch(() => null);
    if (!launched?.run?.run_id) {
      await sleep(500);
      continue;
    }
    // SIGSTOP the spawned gateway directly — resolving the PID via lsof cost
    // up to a second under suite load, by which point the fake-provider run
    // had already completed and the freeze was moot.
    const pid = gateway.pid;
    if (!pid) throw new Error("gateway vanished before the freeze");
    process.kill(pid, "SIGSTOP");
    const status = runStatus();
    if (status === "running" || status === "queued") {
      frozenStatus = status;
      frozenPid = pid;
    } else {
      process.kill(pid, "SIGCONT"); // too late — let it finish and retry
      await sleep(500);
    }
  }
  check("run is persisted as NOT complete at freeze time", frozenPid !== null, `status=${frozenStatus}`);
  if (!frozenPid) throw new Error("could not freeze a mid-evaluation run in 3 attempts — launch persistence or scheduling is broken");

  // Crash it — no graceful shutdown, no finalization.
  process.kill(frozenPid, "SIGKILL");
  await sleep(500);

  // Restart and watch the recovery re-queue it.
  const restartLog = await startGateway();
  const plainLog = restartLog.replace(/\x1b\[[0-9;]*m/g, "");
  check("startup recovery re-queued the interrupted run", /re-queued interrupted benchmark runs.*count=1/i.test(plainLog), plainLog.slice(-200));

  // The resumed run must finish with every cell evaluated — never stuck.
  let finalStatus = null;
  for (let i = 0; i < 60; i++) {
    finalStatus = runStatus();
    if (finalStatus === "complete" || finalStatus === "partial" || finalStatus === "cancelled") break;
    await sleep(1000);
  }
  check("run reaches a terminal state after recovery", finalStatus === "complete" || finalStatus === "partial", `status=${finalStatus}`);
  const done = cellCount("failed") + cellCount("passed");
  check("all 14 cells were evaluated after recovery", done === 14, `cells=${done}/14`);
} finally {
  // Tear down: unfreeze is moot (killed); stop + remove the config dir.
  try { process.kill(gatewayPid(), "SIGKILL"); } catch {}
  try { gateway?.kill(); } catch {}
  await sleep(300);
  rmSync(dir, { recursive: true, force: true });
}

const failed = results.filter((r) => !r.ok);
console.log(JSON.stringify({ drill: "run-crash-recovery", checks: results.length, failed: failed.length }));
if (failed.length) process.exit(1);
