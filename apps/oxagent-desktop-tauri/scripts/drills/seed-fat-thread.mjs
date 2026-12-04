#!/usr/bin/env node
// Seed/cleanup helper for the fat-thread drill (performance plan Phase 0 §1.4):
// ONE session carrying ~800 realistic messages spread across ~10 completed
// runs — plus the agent_runs/steps/events rows `/oxloop` loads with detail —
// inserted directly into the gateway DB (fast, no API round-trips) so the
// drill can time open-to-paint on a thread whose size matches the operator's
// real fat sessions.
//
// Seeded rows are marked in the session's metadata_json so cleanup can never
// touch real sessions (the messages/runs/events cascade from the session row).
//
// Usage:
//   node scripts/drills/seed-fat-thread.mjs seed              # 800 msgs / 10 runs
//   node scripts/drills/seed-fat-thread.mjs seed 1200 15      # custom sizes
//   node scripts/drills/seed-fat-thread.mjs cleanup
//
// Requires OXAGENT_DB_PATH (the gateway's sqlite DB) and the sqlite3 CLI.

import { execSync } from "node:child_process";
import { DB_PATH } from "./lib.mjs";

const MARK = "fat-thread-drill";

function sqlite(sql) {
  if (!DB_PATH) throw new Error("OXAGENT_DB_PATH is required (the gateway's sqlite DB)");
  return execSync(`sqlite3 "${DB_PATH}"`, { input: sql }).toString().trim();
}

const sqlLit = (value) => `'${String(value).replace(/'/g, "''")}'`;
const sqlJson = (value) => sqlLit(JSON.stringify(value));

// Deterministic per-index content fragments so repeated seeds produce the
// same-shaped thread (timings are comparable across phases of the perf plan).
const filler = (prefix, index, sentences) => {
  const parts = [];
  for (let s = 0; s < sentences; s++) {
    parts.push(`${prefix} ${index}:${s} — the quick brown fox jumps over the lazy dog while packmy box with five dozen liquor jugs sizes the tail.`);
  }
  return parts.join(" ");
};

function assistantBody(index) {
  return [
    `## Migration step ${index}`,
    "",
    filler("Analysis", index, 4),
    "",
    "```rust",
    `pub fn step_${index}(input: &MigrationInput) -> Result<Output, Error> {`,
    `    // Deterministic seed body ${index}: realistic rust for the highlight path.`,
    `    let scaled = input.weight * ${index + 1};`,
    `    Ok(Output { scaled, note: format!("step ${index} done") })`,
    "}",
    "```",
    "",
    filler("Next", index, 2),
  ].join("\n");
}

const toolOutput = (index) => filler(`[read] src/mod_${index}.rs — matched lines`, index, 8);

/// Insert the fat session. Message shape mirrors a real tool-using run:
/// each exchange is user → assistant(tool_call) → tool result → assistant
/// text, so the transcript exercises markdown bodies, tool cells, and
/// reasoning traces at realistic sizes (~2.5 KB assistant bodies, ~800 B
/// tool outputs, ~800 B reasoning).
export function seedFatThread({ messages = 800, runs = 10 } = {}) {
  const sessionId = `fat-seed-${Date.now()}`;
  const title = `Fat Drill Thread ${new Date().toISOString().slice(11, 19)}`;
  const now = Date.now();
  const iso = (ms) => new Date(ms).toISOString();

  sqlite(`INSERT INTO sessions (id, created_at, updated_at, title, channel, metadata_json)
    VALUES (${sqlLit(sessionId)}, ${sqlLit(iso(now - 3600_000))}, ${sqlLit(iso(now))}, ${sqlLit(title)}, 'cli', ${sqlJson({ [MARK]: true })});`);

  const perRun = Math.max(4, Math.floor(messages / runs));
  const exchangesPerRun = Math.max(1, Math.floor(perRun / 4));
  const rows = [];
  const runRows = [];
  const stepRows = [];
  const eventRows = [];
  let callSeq = 0;

  for (let r = 0; r < runs; r++) {
    const runId = `${sessionId}-run-${r}`;
    const runStart = now - (runs - r) * 600_000;
    runRows.push(`(${sqlLit(runId)}, ${sqlLit(sessionId)}, 'gateway', NULL, 'seed-model', 'completed', ${sqlLit(iso(runStart))}, ${sqlLit(iso(runStart + 240_000))}, NULL, NULL, NULL, ${exchangesPerRun * 2}, ${exchangesPerRun * 12000}, ${exchangesPerRun * 3000}, ${exchangesPerRun * 15000}, 0, 0, 0, 'unknown', NULL, NULL, 0, 0, 0, 0, 0, ${sqlLit(`${sessionId}-thread`)}, NULL, NULL, NULL, NULL, NULL)`);

    for (let s = 0; s < 12; s++) {
      stepRows.push(`(${sqlLit(runId)}, ${s + 1}, ${sqlLit(`Step ${s + 1} of run ${r}: ${filler("llm", r * 100 + s, 6)}`)}, NULL, 'stop', '[]', '[]', ${sqlLit(iso(runStart + s * 15_000))}, ${sqlLit(iso(runStart + (s + 1) * 15_000))}, ${12000 + s}, ${3000 + s}, ${15000 + s}, NULL, NULL, 'provider_reported', NULL)`);
    }
    for (let e = 0; e < 25; e++) {
      eventRows.push(`(${sqlLit(`${runId}-ev-${e}`)}, ${sqlLit(runId)}, ${sqlLit(sessionId)}, ${sqlLit(e % 5 === 0 ? "tool.completed" : "tokens")}, ${e + 1}, ${sqlLit(`seed event ${e} of run ${r}`)}, ${sqlJson({ seeded: true, run: r, event: e, detail: filler("payload", r * 100 + e, 8) })}, ${sqlLit(iso(runStart + e * 8_000))})`);
    }

    for (let x = 0; x < exchangesPerRun; x++) {
      const t = runStart + x * 20_000;
      const idx = r * exchangesPerRun + x;
      const callId = `call-seed-${++callSeq}`;
      rows.push(`(${sqlLit(sessionId)}, 'user', ${sqlLit(filler(`In migration step ${idx}, explain`, idx, 1))}, ${sqlLit(iso(t))}, '[]', '[]', '[]', NULL, NULL, NULL, NULL)`);
      rows.push(`(${sqlLit(sessionId)}, 'assistant', '', ${sqlLit(iso(t + 5_000))}, ${sqlJson([{ id: callId, name: "workspace", arguments: { action: "read", path: `src/mod_${idx}.rs` } }])}, '[]', '[]', NULL, 'seed-model', NULL, NULL)`);
      rows.push(`(${sqlLit(sessionId)}, 'tool', ${sqlLit(toolOutput(idx))}, ${sqlLit(iso(t + 6_000))}, '[]', '[]', '[]', ${sqlLit(callId)}, NULL, NULL, NULL)`);
      rows.push(`(${sqlLit(sessionId)}, 'assistant', ${sqlLit(assistantBody(idx))}, ${sqlLit(iso(t + 10_000))}, '[]', '[]', '[]', NULL, 'seed-model', ${sqlLit(filler("thinking", idx, 6))}, 4200)`);
    }
  }

  const chunk = (table, columns, list, size = 200) => {
    for (let i = 0; i < list.length; i += size) {
      sqlite(`INSERT INTO ${table} (${columns}) VALUES ${list.slice(i, i + size).join(",")};`);
    }
  };
  chunk("messages", "session_id, role, content, timestamp, tool_calls_json, tool_results_json, attachments_json, tool_call_id, model, reasoning_content, reasoning_ms", rows);
  chunk("agent_runs", "run_id, session_id, channel, user_id, model, status, started_at, finished_at, final_response, final_reasoning, error, total_tool_calls, prompt_tokens, completion_tokens, total_tokens, reported_reasoning_tokens, reasoning_tokens_complete, estimated_reasoning_tokens, usage_source, provider_attempts, provider_retry_count, provider_attempts_complete, cached_input_tokens, cache_write_tokens, cache_miss_tokens, cache_breakdown_calls, thread_id, route_mode, requested_agent, selected_agent, reasoning_effort, thinking_style", runRows);
  chunk("agent_run_steps", "run_id, iteration, llm_content, llm_reasoning, finish_reason, tool_calls_json, tool_results_json, started_at, finished_at, prompt_tokens, completion_tokens, total_tokens, reasoning_tokens, reasoning_tokens_estimate, usage_source, provider_attempts", stepRows);
  chunk("agent_run_events", "event_id, run_id, session_id, name, iteration, message, payload_json, created_at", eventRows);

  const landed = Number(sqlite(`SELECT COUNT(*) FROM messages WHERE session_id = ${sqlLit(sessionId)};`));
  return { sessionId, title, messages: landed, runs: runRows.length, steps: stepRows.length, events: eventRows.length };
}

/// The seeded session id, when one exists (re-run measurement without reseeding).
export function fatThreadSessionId() {
  const row = sqlite(`SELECT id FROM sessions WHERE json_extract(metadata_json, '$.${MARK}') = 1 ORDER BY created_at DESC LIMIT 1;`);
  return row || null;
}

/// How many transcript blocks the fat thread should render (everything except
/// the role:tool rows, which render inside their call's cell, not as blocks).
///
/// Scoped to ONE session: a leftover seed from a `--keep` run (or a failed
/// cleanup) would otherwise inflate the expectation and fail the drill's
/// truncation guard on a transcript that is in fact complete.
export function fatThreadBlockCount(sessionId) {
  const scope = sessionId
    ? `m.session_id = ${sqlLit(sessionId)}`
    : `json_extract(s.metadata_json, '$.${MARK}') = 1`;
  return Number(sqlite(
    `SELECT COUNT(*) FROM messages m JOIN sessions s ON s.id = m.session_id
     WHERE ${scope} AND m.role != 'tool';`,
  ));
}

export function cleanupFatThread() {
  const ids = sqlite(`SELECT id FROM sessions WHERE json_extract(metadata_json, '$.${MARK}') = 1;`)
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean);
  if (!ids.length) return 0;
  const list = ids.map(sqlLit).join(",");
  // Explicit child deletes, not ON DELETE CASCADE: the sqlite3 CLI runs with
  // foreign_keys OFF by default, so a bare session delete would orphan every
  // seeded message/run/step/event row in the operator's DB.
  sqlite(`DELETE FROM agent_run_events WHERE session_id IN (${list});
    DELETE FROM agent_run_steps WHERE run_id IN (SELECT run_id FROM agent_runs WHERE session_id IN (${list}));
    DELETE FROM agent_runs WHERE session_id IN (${list});
    DELETE FROM messages WHERE session_id IN (${list});
    DELETE FROM sessions WHERE id IN (${list});`);
  return ids.length;
}

// Direct CLI mode (only when run as the main module — importing it from a
// drill must not interpret the drill's argv).
import { pathToFileURL } from "node:url";
const isMain = process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href;
if (isMain) {
  const [cmd, messagesArg, runsArg] = process.argv.slice(2);
  if (cmd === "seed") {
    const seeded = seedFatThread({ messages: Number(messagesArg || 800), runs: Number(runsArg || 10) });
    console.log(`seeded ${seeded.messages} messages / ${seeded.runs} runs on ${seeded.sessionId} (marked for cleanup)`);
  } else if (cmd === "cleanup") {
    console.log(`removed ${cleanupFatThread()} seeded session(s)`);
  } else {
    console.error(`unknown command: ${cmd} (want seed [messages] [runs] | cleanup)`);
    process.exit(2);
  }
}
