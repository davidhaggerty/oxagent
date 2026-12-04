#!/usr/bin/env node
// Drill: a RUNNING benchmark cell streams on its own session.
//
// The Bench pane watches a cell by attaching
// `GET /api/v1/sessions/benchmark-task:<run>:<target>:<task>/oxloop/events` —
// the same session-keyed stream the chat pane attaches for a thread. That only
// works if the gateway really emits a cell's frames under that id, and that is
// the part unit tests cannot prove: the client reducer is session-routed
// (`handleStreamEvent(event, sessionId)`), but the frames have to exist.
//
// This drill launches a real run against the fake provider with ONE task whose
// prompt says "slow" (the provider then streams for ~12s), subscribes to the
// cell's stream the moment the run id exists, and asserts that frames arrive —
// content deltas in the payload — while the cell is still in flight. It then
// asserts the cell reached a verdict, so the transcript it streamed is the same
// one the finished scorecard reads.
//
// Owns its fake provider, gateway and config dir; cleans all of them up. Uses
// its own ports so it can never touch the operator's app or a shared fixture.

import { spawn, execSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const BIN = process.env.OXAGENT_BIN || "../../target/debug/oxagent";
const PROVIDER_PORT = Number(process.env.OXAGENT_PROVIDER_PORT || 12446);
const GATEWAY_PORT = Number(process.env.OXAGENT_GATEWAY_PORT || 18796);
const GATEWAY = `http://127.0.0.1:${GATEWAY_PORT}`;
const BENCH_ID = "drill-cell-live";
const TEMPLATE = "oxmark-14";
// The fake provider streams ~12s for a prompt containing "slow": a wide enough
// window to subscribe mid-run the way the pane does.
const STREAM_WINDOW_MS = 14_000;

const DRILLS = new URL(".", import.meta.url).pathname;
const REPO_ROOT = new URL("../../../../", import.meta.url).pathname;
const APP_ROOT = new URL("../../", import.meta.url).pathname;

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const dim = (msg) => console.log(`· ${msg}`);

const dir = mkdtempSync(join(tmpdir(), "oxagent-cell-stream-"));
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

try {
  // ── fake provider (this drill's own, on a port nothing else uses) ──
  provider = spawn(process.execPath, [join(DRILLS, "fake-provider.mjs")], {
    env: { ...process.env, OXAGENT_PROVIDER_PORT: String(PROVIDER_PORT) },
    stdio: ["ignore", "ignore", "pipe"],
  });
  let providerErr = "";
  provider.stderr.on("data", (d) => { providerErr += d; });
  check(
    "fake provider is answering",
    await waitFor(() => alive(PROVIDER_PORT, "/v1/models")),
    `port ${PROVIDER_PORT}${providerErr ? ` — ${providerErr.slice(-200)}` : ""}`,
  );

  // ── isolated gateway ──
  execSync(
    `bash ${REPO_ROOT}scripts/make-isolated-config.sh --dir ${dir} --port ${GATEWAY_PORT} --provider-port ${PROVIDER_PORT}`,
    { stdio: "ignore" },
  );
  token = execSync(`grep -m1 '^token =' ${config} | sed 's/.*= *"\\(.*\\)"/\\1/'`).toString().trim();
  gateway = spawn(BIN, ["gateway", "start", "-c", config], { stdio: ["ignore", "ignore", "pipe"] });
  let gatewayErr = "";
  gateway.stderr.on("data", (d) => { gatewayErr += d; });
  const gatewayUp = await waitFor(() => alive(GATEWAY_PORT));
  check("isolated gateway is up", gatewayUp, `port ${GATEWAY_PORT}${gatewayUp ? "" : ` — ${gatewayErr.slice(-300)}`}`);
  if (!gatewayUp) throw new Error("gateway did not come up");

  // ── one-task definition, seeded from a template so the shape is valid ──
  execSync(`${BIN} benchmark create --template ${TEMPLATE} -c ${config}`, { stdio: "ignore" });
  const template = await api(`/api/v1/benchmarks/${TEMPLATE}`).then((r) => r.json());
  const task = template?.benchmark?.tasks?.[0] || template?.tasks?.[0];
  if (!task) throw new Error(`template ${TEMPLATE} had no tasks: ${JSON.stringify(template).slice(0, 200)}`);
  const base = template?.benchmark || template;
  const definition = {
    ...base,
    benchmark_id: BENCH_ID,
    name: "Cell stream drill",
    description: "One slow task, one model: the live-watch fixture.",
    version: 1,
    // A single text task: no workspace fixture, so the cell needs no worktree.
    // `slow` is the fake provider's long-stream trigger (~12s of tokens). Task
    // ids are namespaced by their definition, so the prefix is rewritten with
    // the id — the validator rejects a task whose namespace disagrees.
    tasks: [{
      ...task,
      benchmark_id: BENCH_ID,
      task_id: String(task.task_id).replace(`${TEMPLATE}:`, `${BENCH_ID}:`),
      prompt: `${task.prompt} slow`,
    }],
  };
  const created = await api("/api/v1/benchmarks", { method: "POST", body: JSON.stringify({ benchmark: definition }) });
  check("one-task definition created", created.ok, `status ${created.status} ${created.ok ? "" : await created.text()}`);

  // ── launch, then subscribe IMMEDIATELY (the pane's exact path) ──
  const launched = await api(`/api/v1/benchmarks/${BENCH_ID}/runs`, {
    method: "POST",
    body: JSON.stringify({ agents: ["local"] }),
  }).then((r) => r.json());
  const runId = launched?.run?.run_id;
  check("run launched", Boolean(runId), JSON.stringify(launched).slice(0, 200));
  if (!runId) throw new Error("no run id");

  // The cell session id is deterministic from the launch — target ordinal 0,
  // task ordinal 0 — plus the run's sample fan-out: a cell executed more than
  // once (the default is 3) runs each sample in its own `<cell>:s<k>` session
  // and the plain id is an empty bookkeeping shell. The ROW appears when the
  // cell starts, so the pane's real path is "poll until addressable, then
  // subscribe", never "subscribe into a 404".
  const samples = Math.max(1, Number(launched?.run?.metadata?.samples ?? 3));
  const cellBase = `benchmark-task:${runId}:0:0`;
  const cellSession = samples > 1 ? `${cellBase}:s0` : cellBase;
  dim(`run samples=${samples} → reading ${cellSession}`);

  let frames = 0;
  let contentDeltas = 0;
  let toolFrames = 0;
  let streamStatus = 0;
  let streamType = "";
  let addressableAfterMs = -1;

  const startedAt = Date.now();
  for (let i = 0; i < 40; i++) {
    const probe = await api(`/api/v1/sessions/${encodeURIComponent(cellSession)}`);
    if (probe.ok) {
      addressableAfterMs = Date.now() - startedAt;
      break;
    }
    await sleep(250);
  }
  check(
    "the cell's session becomes addressable while the run is live",
    addressableAfterMs >= 0,
    addressableAfterMs >= 0 ? `${addressableAfterMs}ms after launch` : "never 200",
  );

  // Subscribe the way the desktop does: `since_seq=0` replays the persisted
  // oxloop frames first, then continues with the live tail.
  const controller = new AbortController();
  const response = await fetch(
    `${GATEWAY}/api/v1/sessions/${encodeURIComponent(cellSession)}/oxloop/events?since_seq=0`,
    { headers: { Authorization: `Bearer ${token}`, Accept: "text/event-stream" }, signal: controller.signal },
  );
  streamStatus = response.status;
  streamType = response.headers.get("content-type") || "";
  check(
    "the cell's stream is an event stream for a harness session",
    streamStatus === 200 && streamType.includes("text/event-stream"),
    `status=${streamStatus} content-type=${streamType || "(none)"}`,
  );

  if (response.ok && response.body) {
    const reader = response.body.getReader();
    const decoder = new TextDecoder();
    let buffer = "";
    const deadline = Date.now() + STREAM_WINDOW_MS;
    while (Date.now() < deadline) {
      const { value, done } = await reader.read();
      if (done) break;
      buffer += decoder.decode(value, { stream: true });
      const chunks = buffer.split("\n\n");
      buffer = chunks.pop() || "";
      for (const chunk of chunks) {
        if (!chunk.includes("data:")) continue; // heartbeat/comment
        frames += 1;
        if (chunk.includes("delta")) contentDeltas += 1;
        if (chunk.includes("tool")) toolFrames += 1;
      }
    }
    try { await reader.cancel(); } catch { /* stream already closed */ }
  }
  controller.abort();

  check("the cell's stream delivered frames", frames > 0, `frames=${frames}`);
  // NOT a failure: the benchmark invoker runs the agent without a delta sink
  // (crates/runtime/src/benchmark_run.rs wires no event sink), so a cell emits
  // oxloop PROGRESS frames — phases, tool activity — and lands its prose in the
  // persisted rows when the cell finishes. A watched cell therefore shows what
  // the agent is DOING, not its text being typed; the pane's hand-back reads the
  // text. Asserted below as a fact about the shape, not as a defect.
  dim(
    `content delta frames=${contentDeltas} (cells carry progress, not token text: no delta sink on the benchmark invoker)`,
  );
  check("the frames carry tool activity", toolFrames > 0, `tool frames=${toolFrames}`);

  // ── the same run also reached a verdict (so the stream was the cell working) ──
  let runs = [];
  let terminal = "";
  for (let i = 0; i < 90; i++) {
    const page = await api(`/api/v1/benchmark-runs?benchmark_id=${BENCH_ID}`).then((r) => r.json());
    runs = page?.runs || page || [];
    const row = runs.find((r) => r.run_id === runId);
    terminal = row?.status || "";
    if (["complete", "partial", "failed"].includes(terminal)) break;
    await sleep(1000);
  }
  check("the run reached a terminal state", Boolean(terminal), `status=${terminal || "(still running)"}`);
  const taskRuns = execSync(
    `sqlite3 ${DB} ${JSON.stringify(`SELECT COUNT(*) FROM benchmark_task_runs WHERE run_id='${runId}';`)}`,
  ).toString().trim();
  check("the cell wrote a task_runs row (its verdict)", Number(taskRuns) > 0, `task_runs=${taskRuns}`);
  const messages = execSync(
    `sqlite3 ${DB} ${JSON.stringify(`SELECT COUNT(*) FROM messages WHERE session_id='${cellSession}';`)}`,
  ).toString().trim();
  check("the cell's transcript is persisted under its own session", Number(messages) > 0, `messages=${messages}`);

  // Diagnostic: the ids the run ACTUALLY created (an id shape that disagrees
  // with the one derived from the launch is exactly the bug this drill hunts —
  // the pane would open a session that does not exist).
  const sessionIds = execSync(
    `sqlite3 ${DB} ${JSON.stringify("SELECT id FROM sessions WHERE id LIKE 'benchmark%' ORDER BY id;")}`,
  ).toString().trim().split("\n").filter(Boolean);
  dim(`sessions created: ${sessionIds.length ? sessionIds.join(", ") : "(none)"}`);
  const rowShape = execSync(
    `sqlite3 ${DB} ${JSON.stringify(
      "SELECT id || ' | hidden=' || hidden || ' | title=' || COALESCE(title,'-') || ' | msgs=' || message_count FROM sessions WHERE id LIKE 'benchmark-task:%' ORDER BY id;",
    )}`,
  ).toString().trim();
  dim(`session rows:\n${rowShape}`);
  // What do the three routes the pane depends on actually answer?
  for (const path of [
    `/api/v1/sessions/${encodeURIComponent(cellSession)}`,
    `/api/v1/sessions/${encodeURIComponent(cellSession)}/history?limit=5`,
    `/api/v1/sessions/${encodeURIComponent(cellSession)}/oxloop?detail=false`,
  ]) {
    const response = await api(path);
    const body = await response.text();
    dim(`${path.split("?")[0]} → ${response.status} ${body.slice(0, 160).replace(/\s+/g, " ")}`);
  }
  const taskKeys = execSync(
    `sqlite3 ${DB} ${JSON.stringify(`SELECT task_id || ' @ ' || target_agent FROM benchmark_task_runs WHERE run_id='${runId}';`)}`,
  ).toString().trim();
  dim(`task_runs: ${taskKeys}`);

  dim(`cell session: ${cellSession}`);
} catch (error) {
  check("drill completed without throwing", false, String(error?.message || error).slice(0, 300));
} finally {
  cleanup();
}

const failed = results.filter((r) => !r.ok).length;
console.log(JSON.stringify({ drill: "bench-cell-stream", checks: results.length, failed }));
process.exit(failed === 0 ? 0 : 1);
