#!/usr/bin/env node
// Drill: a fan-out benchmark run surfaces every verdict as its cell lands.
//
// The queue card, matrix, and Command Center all read server state — the run
// row (`GET /api/v1/benchmark-runs…`), its `metadata.current_cells`, and the
// supervisor registry (`GET /api/v1/command-center`). That state used to be
// written only when the LAST cell finished, so a run whose cells took minutes
// read "0 of N cells" and "queued" for its whole wall clock, and a cell that
// awaited a human review was written as a fabricated `failed`.
//
// This drill launches a real two-cell run against the fake provider — one fast
// task, one slow (~12s stream) — and asserts, WHILE the slow cell is still in
// flight:
//   1. the run row reads `running`,
//   2. `metadata.current_cells` names the cell in flight,
//   3. the Command Center entry reads `running` (the supervisor flip),
//   4. the fast cell's `benchmark_task_runs` row is already there, reading
//      `completed` + review `pending` — finished at its own finish, unscored.
// It then waits for the terminal state and asserts the pending reviews survive
// the final persist untouched.
//
// Owns its fake provider, gateway and config dir; cleans all of them up. Uses
// its own ports so it can never touch the operator's app or a shared fixture.

import { spawn, execSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const BIN = process.env.OXAGENT_BIN || "../../target/debug/oxagent";
const PROVIDER_PORT = Number(process.env.OXAGENT_PROVIDER_PORT || 12447);
const GATEWAY_PORT = Number(process.env.OXAGENT_GATEWAY_PORT || 18797);
const GATEWAY = `http://127.0.0.1:${GATEWAY_PORT}`;
const BENCH_ID = "drill-live-progress";
const TEMPLATE = "oxmark-14";
// The fake provider streams ~12s for a prompt containing "slow": wide enough
// that the fast cell's verdict lands well inside the slow cell's flight.
const SLOW_WINDOW_MS = 12_000;

const DRILLS = new URL(".", import.meta.url).pathname;
const REPO_ROOT = new URL("../../../../", import.meta.url).pathname;

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const dim = (msg) => console.log(`· ${msg}`);

const dir = mkdtempSync(join(tmpdir(), "oxagent-live-progress-"));
const config = join(dir, "config.toml");
const DB = join(dir, "memory.db");
let provider = null;
let gateway = null;
let token = "";

const api = (path, options = {}) =>
  fetch(`${GATEWAY}${path}`, {
    ...options,
    headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}`, ...(options.headers || {}) },
  });

const alive = (port, path = "/health") =>
  fetch(`http://127.0.0.1:${port}${path}`).then((r) => r.ok).catch(() => false);

async function waitFor(probe, attempts = 80, gap = 250) {
  for (let i = 0; i < attempts; i++) {
    if (await probe()) return true;
    await sleep(gap);
  }
  return false;
}

const cleanup = () => {
  for (const child of [gateway, provider]) {
    try { child?.kill("SIGTERM"); } catch { /* already gone */ }
  }
  try { rmSync(dir, { recursive: true, force: true }); } catch { /* best effort */ }
};

const runRow = async (runId) => {
  const page = await api(`/api/v1/benchmark-runs?benchmark_id=${BENCH_ID}`).then((r) => r.json());
  const runs = page?.runs || page || [];
  return runs.find((r) => r.run_id === runId) || null;
};

try {
  // ── fake provider (this drill's own, on a port nothing else uses) ──
  provider = spawn(process.execPath, [join(DRILLS, "fake-provider.mjs")], {
    env: { ...process.env, OXAGENT_PROVIDER_PORT: String(PROVIDER_PORT) },
    stdio: ["ignore", "ignore", "pipe"],
  });
  check(
    "fake provider is answering",
    await waitFor(() => alive(PROVIDER_PORT, "/v1/models")),
    `port ${PROVIDER_PORT}`,
  );

  // ── isolated gateway ──
  execSync(
    `bash ${REPO_ROOT}scripts/make-isolated-config.sh --dir ${dir} --port ${GATEWAY_PORT} --provider-port ${PROVIDER_PORT}`,
    { stdio: "ignore" },
  );
  token = execSync(`grep -m1 '^token =' ${config} | sed 's/.*= *"\\(.*\\)"/\\1/'`).toString().trim();
  gateway = spawn(BIN, ["gateway", "start", "-c", config], { stdio: ["ignore", "ignore", "pipe"] });
  const gatewayUp = await waitFor(() => alive(GATEWAY_PORT));
  check("isolated gateway is up", gatewayUp, `port ${GATEWAY_PORT}`);
  if (!gatewayUp) throw new Error("gateway did not come up");

  // ── two-task definition: the first finishes fast, the second streams slow ──
  execSync(`${BIN} benchmark create --template ${TEMPLATE} -c ${config}`, { stdio: "ignore" });
  const template = await api(`/api/v1/benchmarks/${TEMPLATE}`).then((r) => r.json());
  const base = template?.benchmark || template;
  const templateTask = base?.tasks?.[0];
  if (!templateTask) throw new Error(`template ${TEMPLATE} had no tasks: ${JSON.stringify(template).slice(0, 200)}`);
  const reId = (task, ordinal) => ({
    ...task,
    benchmark_id: BENCH_ID,
    task_id: `${BENCH_ID}:task-${ordinal}`,
    ordinal,
    scoring_rules: { ...(task.scoring_rules || {}), human_review: true },
  });
  const fastTask = reId(templateTask, 0);
  const slowTask = { ...reId(templateTask, 1), prompt: `${templateTask.prompt} slow` };
  const definition = {
    ...base,
    benchmark_id: BENCH_ID,
    name: "Live progress drill",
    description: "One fast cell, one slow cell: the mid-flight visibility fixture.",
    version: 1,
    cell_concurrency: 2,
    tasks: [fastTask, slowTask],
  };
  const created = await api("/api/v1/benchmarks", { method: "POST", body: JSON.stringify({ benchmark: definition }) });
  check("two-task definition created", created.ok, `status ${created.status} ${created.ok ? "" : await created.text()}`);

  // ── launch: single sample per cell so the slow cell is ~one stream window ──
  const launched = await api(`/api/v1/benchmarks/${BENCH_ID}/runs`, {
    method: "POST",
    body: JSON.stringify({ agents: ["local"], samples: 1 }),
  }).then((r) => r.json());
  const runId = launched?.run?.run_id;
  check("run launched", Boolean(runId), JSON.stringify(launched).slice(0, 200));
  if (!runId) throw new Error("no run id");
  const samples = Number(launched?.run?.metadata?.samples ?? 0);
  check("the run runs one sample per cell", samples === 1, `metadata.samples=${samples}`);

  // ── MID-FLIGHT: the run is visible as it works, not after it ends ──
  // The slow cell holds the run open for ~SLOW_WINDOW_MS; everything below
  // must become true inside that window, before any terminal state.
  let sawRunning = false;
  let sawLiveCells = false;
  let sawCommandCenterRunning = false;
  let fastRowMidFlight = null;
  const deadline = Date.now() + SLOW_WINDOW_MS;
  while (Date.now() < deadline) {
    const row = await runRow(runId);
    const status = row?.status || "";
    if (["complete", "partial", "failed", "cancelled"].includes(status)) {
      dim(`run went terminal early (${status}) — mid-flight window missed`);
      break;
    }
    sawRunning ||= status === "running";
    const live = row?.metadata?.current_cells;
    sawLiveCells ||= Array.isArray(live) && live.length > 0;
    if (!fastRowMidFlight && Array.isArray(row?.task_runs)) {
      const cell = row.task_runs.find((t) => t.task_id === fastTask.task_id);
      if (cell) fastRowMidFlight = { status: cell.status, review: cell.review_state };
    }
    if (!sawCommandCenterRunning) {
      const cc = await api("/api/v1/command-center").then((r) => r.json());
      const entry = (cc?.runs || []).find((r) => r.run_id === runId);
      sawCommandCenterRunning = entry?.status === "running";
    }
    if (sawRunning && sawLiveCells && sawCommandCenterRunning && fastRowMidFlight) break;
    await sleep(500);
  }
  check("the run row reads running mid-flight", sawRunning, "status never 'running' before terminal");
  check("current_cells names the cell in flight mid-flight", sawLiveCells, "metadata.current_cells stayed empty");
  check("the Command Center entry reads running mid-flight", sawCommandCenterRunning, "supervisor entry never flipped past 'queued'");
  check(
    "the fast cell's verdict landed in the run row mid-flight",
    Boolean(fastRowMidFlight),
    fastRowMidFlight ? `status=${fastRowMidFlight.status} review=${fastRowMidFlight.review}` : "no task_runs row for the fast cell while the slow cell ran",
  );
  check(
    "the fast cell reads completed + review pending (not a fabricated failure)",
    fastRowMidFlight?.status === "completed" && fastRowMidFlight?.review === "pending",
    fastRowMidFlight ? `status=${fastRowMidFlight.status} review=${fastRowMidFlight.review}` : "no row",
  );

  // Diagnostic: what is the slow cell doing after its stream window should
  // have closed? The pane's own oxloop summary route answers in one read.
  await sleep(4000);
  const slowSession = `benchmark-task:${runId}:0:1`;
  const slowOxloop = await api(`/api/v1/sessions/${encodeURIComponent(slowSession)}/oxloop?detail=false`)
    .then((r) => r.text())
    .catch((e) => String(e));
  dim(`slow cell oxloop @ stream+4s: ${String(slowOxloop).slice(0, 360).replace(/\s+/g, " ")}`);

  // ── cancel: the operator's stop keeps every verdict already landed ──
  // With the fake provider the slow cell cycles the loop for minutes
  // (verified pre-existing on main — the same stall this drill's mid-flight
  // checks used to be blind to). Cancelling is what an operator does with a
  // run like that, and the finished cell's verdict must survive it.
  await api(`/api/v1/benchmark-runs/${encodeURIComponent(runId)}/cancel`, { method: "POST" });
  let terminal = "";
  let finalRow = null;
  for (let i = 0; i < 60; i++) {
    finalRow = await runRow(runId);
    terminal = finalRow?.status || "";
    if (terminal === "cancelled") break;
    await sleep(500);
  }
  check("the cancelled run reports cancelled", terminal === "cancelled", `status=${terminal || "(never cancelled)"}`);
  const taskRuns = Array.isArray(finalRow?.task_runs) ? finalRow.task_runs : [];
  const fastFinal = taskRuns.find((t) => t.task_id === fastTask.task_id);
  check(
    "the fast cell's verdict survived the cancel",
    Boolean(fastFinal),
    `task_runs=${taskRuns.length}`,
  );
  check(
    "the fast cell stayed completed + review pending through the cancel",
    fastFinal?.status === "completed" && fastFinal?.review_state === "pending",
    fastFinal ? `status=${fastFinal.status} review=${fastFinal.review_state}` : "no row",
  );
  const cleared = !finalRow?.metadata?.current_cells;
  check(
    "current_cells is cleared once the run ends",
    cleared,
    `current_cells=${JSON.stringify(finalRow?.metadata?.current_cells)}`,
  );

  dim(`run: ${runId} (${terminal}); DB rows:`);
  const rows = execSync(
    `sqlite3 ${DB} ${JSON.stringify(`SELECT target_agent || ' | ' || task_id || ' | ' || status || ' | review=' || COALESCE(review_state,'-') || ' | reason=' || COALESCE(failure_reason,'-') FROM benchmark_task_runs WHERE run_id='${runId}';`)}`,
  ).toString().trim();
  dim(rows);
  const slowRun = execSync(
    `sqlite3 ${DB} ${JSON.stringify(`SELECT status FROM agent_runs WHERE session_id='${slowSession}';`)}`,
  ).toString().trim();
  dim(`slow cell agent_run status: ${slowRun || "(none)"}`);
} catch (error) {
  check("drill completed without throwing", false, String(error?.message || error).slice(0, 300));
} finally {
  cleanup();
}

const failed = results.filter((r) => !r.ok).length;
console.log(JSON.stringify({ drill: "bench-live-progress", checks: results.length, failed }));
process.exit(failed === 0 ? 0 : 1);
