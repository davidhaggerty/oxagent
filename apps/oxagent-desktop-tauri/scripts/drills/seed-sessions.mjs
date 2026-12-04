#!/usr/bin/env node
// Seed/cleanup helper for the sidebar-scale drill (smoke journey item 12):
// inserts N sessions directly into the gateway DB (fast — no API round-trips)
// and removes exactly the seeded rows afterwards.
//
// Seeded rows are marked in metadata_json (`seeded_by: "sidebar-scale-drill"`)
// so cleanup can never touch real sessions.
//
// Usage:
//   node scripts/drills/seed-sessions.mjs seed <N>        # insert N sessions
//   node scripts/drills/seed-sessions.mjs cleanup         # delete seeded rows
//
// Or programmatically from a drill: seedSessions(n) / cleanupSeeded().
// Requires OXAGENT_DB_PATH (the gateway's sqlite DB) and the sqlite3 CLI.

import { execSync } from "node:child_process";
import { DB_PATH } from "./lib.mjs";

const MARK = "sidebar-scale-drill";
const now = () => new Date().toISOString();

function sqlite(sql) {
  if (!DB_PATH) throw new Error("OXAGENT_DB_PATH is required (the gateway's sqlite DB)");
  // Pipe the SQL through stdin — interpolating raw JSON into a shell
  // double-quoted string would need nested-quote escaping.
  return execSync(`sqlite3 "${DB_PATH}"`, { input: sql }).toString().trim();
}

export function seedSessions(count, projects = 10) {
  const stamp = now();
  const rows = [];
  for (let i = 0; i < count; i++) {
    const id = `bench-seed-${Date.now()}-${i}`;
    // Spread the seeds across `projects` project roots: the sidebar caps each
    // project group at 30 threads (SHOW_ALL_CAP, #207), so a 300-session seed
    // in ONE group would render only 30 cards. 10 projects x 30 = the ~300
    // cards the scale drill measures.
    const project = `/tmp/bench-proj-${i % projects}`;
    rows.push(`('${id}', '${stamp}', '${stamp}', 'bench-${i}', 'cli', '{"${MARK}": true, "oxagent.project_root": "${project}"}')`);
  }
  // One INSERT with a VALUES list keeps it fast at 300 rows. The column list is
  // the live schema's (`sessions` has no user_id since the v48 dead-schema
  // prune); hidden/archived are generated columns and must not be listed.
  const sql = `INSERT INTO sessions (id, created_at, updated_at, title, channel, metadata_json) VALUES ${rows.join(",")};`;
  sqlite(sql);
  return count;
}

/// How many metadata-marked seed rows currently exist — the drill calls this
/// right after seeding to confirm the rows landed in the gateway's DB (a seed
/// aimed at the wrong file would otherwise boot 0 cards and false-timeout).
export function seededSessionCount() {
  return Number(sqlite(`SELECT COUNT(*) FROM sessions WHERE json_extract(metadata_json, '$.${MARK}') = 1;`));
}

export function cleanupSeeded() {
  const n = seededSessionCount();
  sqlite(`DELETE FROM sessions WHERE json_extract(metadata_json, '$.${MARK}') = 1;`);
  return Number(n);
}

// Direct CLI mode (only when run as the main module — importing it from a
// drill must not interpret the drill's argv).
import { pathToFileURL } from "node:url";
const isMain = process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href;
if (isMain) {
  const [cmd, arg] = process.argv.slice(2);
  if (cmd === "seed") {
    const n = seedSessions(Number(arg || 300));
    console.log(`seeded ${n} sessions (marked for cleanup)`);
  } else if (cmd === "cleanup") {
    console.log(`removed ${cleanupSeeded()} seeded session(s)`);
  } else {
    console.error(`unknown command: ${cmd} (want seed <N> | cleanup)`);
    process.exit(2);
  }
}
