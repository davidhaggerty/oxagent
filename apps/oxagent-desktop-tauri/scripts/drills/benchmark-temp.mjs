#!/usr/bin/env node
// Benchmark-run temperature metadata drill (smoke journey item 14): launches
// an oxmark-14 run with an explicit temperature and asserts the stored
// metadata is the clean rounded value — 0.7, not the f32 expansion
// 0.699999988079071. Guards the wire-rounding class (#356/#361/#362) at the
// benchmark write site: the scorecard's own display rounding would mask a
// regression, and only the stored value is the truth.
//
// Usage:
//   npm run drill:benchmark-temp
// Requires a running gateway with the oxmark-14 benchmark seeded (the a11y
// job's pattern) and OXAGENT_DB_PATH (row-level assert).
//
// The run is cancelled after the assert; a completed fake-provider run is
// also fine (the metadata persists).

import { GATEWAY, TOKEN, probeGateway } from "./lib.mjs";
import { execSync } from "node:child_process";

const DB_PATH = process.env.OXAGENT_DB_PATH || "";
if (!DB_PATH) throw new Error("OXAGENT_DB_PATH is required (the gateway's sqlite DB)");

const log = (...a) => console.log("[benchmark-temp]", ...a);

await probeGateway();

// Liveness: the benchmark must exist (mirrors the a11y seed requirement).
const benchmarks = await (await fetch(`${GATEWAY}/api/v1/benchmarks`, { headers: { Authorization: `Bearer ${TOKEN}` } })).json();
const ids = (benchmarks.benchmarks || benchmarks || []).map((b) => b.benchmark_id);
if (!ids.includes("oxmark-14")) {
  throw new Error("oxmark-14 not seeded — create it (oxagent benchmark create --template oxmark-14) or point at a gateway that has it");
}

const TARGET = 0.7;
const launched = await (await fetch(`${GATEWAY}/api/v1/benchmarks/oxmark-14/runs`, {
  method: "POST",
  headers: { "Content-Type": "application/json", Authorization: `Bearer ${TOKEN}` },
  body: JSON.stringify({ agents: ["local"], temperature: TARGET, samples: 1 }),
})).json();
const runId = launched?.run?.run_id;
if (!runId) throw new Error(`launch failed: ${JSON.stringify(launched).slice(0, 200)}`);
log(`launched ${runId} with temperature ${TARGET}`);

// The runner writes metadata at run start — poll for the value, then cancel.
let stored = null;
for (let i = 0; i < 60; i++) {
  stored = execSync(
    `sqlite3 "${DB_PATH}" "SELECT json_extract(metadata_json, '$.temperature') FROM benchmark_runs WHERE run_id='${runId}';"`
  ).toString().trim();
  if (stored) break;
  await new Promise((r) => setTimeout(r, 500));
}
const status = execSync(
  `sqlite3 "${DB_PATH}" "SELECT status FROM benchmark_runs WHERE run_id='${runId}';"`
).toString().trim();

// Cleanup: cancel if still queued/running (a completed run is fine to keep).
if (status === "queued" || status === "running") {
  await fetch(`${GATEWAY}/api/v1/benchmark-runs/${runId}/cancel`, { method: "POST", headers: { Authorization: `Bearer ${TOKEN}` } }).catch(() => {});
  log("run cancelled after assert");
}

if (!stored) throw new Error(`run metadata temperature never appeared (status ${status}) — the write site did not fire`);
if (stored !== String(TARGET)) {
  throw new Error(`run metadata temperature = ${stored}, expected ${TARGET} — f32 expansion leaked into the wire (the #356/#361/#362 class)`);
}
log(`metadata temperature ${stored} — clean (no f32 expansion)`);
log("LIVE VALIDATION PASSED");
