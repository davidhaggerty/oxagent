#!/usr/bin/env node
// Drill: packaging freshness (release-readiness ledger).
//
// Two standing counted rows for the ship pipeline:
//
//   1. `bump-version.sh --check` — all eight version locations agree (the
//      missed-lockfile class from PR #330).
//   2. `prepare:gateway` desktop-bundle ≡ gateway-binary freshness — the
//      binary the Tauri bundle ships (src-tauri/resources/oxagent) must be
//      byte-identical to the release gateway (target/release/oxagent). A
//      stale copy means the desktop app spawns a gateway running OLD code
//      while every drill and CLI check runs the new one — the exact
//      "testing against a stale process verifies nothing" trap, in shipped
//      form.
//
// The drill runs prepare:gateway itself (it copies the existing release
// binary without rebuilding), then hash-compares. Local-only: the resources
// binary is gitignored, so refreshing mutates nothing tracked.

import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";

const APP_ROOT = new URL("../../", import.meta.url).pathname;
const REPO_ROOT = new URL("../../../../", import.meta.url).pathname;
const RELEASE_BIN = join(REPO_ROOT, "target", "release", "oxagent");
const BUNDLED_BIN = join(APP_ROOT, "src-tauri", "resources", "oxagent");
const NOTICES = join(APP_ROOT, "src-tauri", "resources", "third-party-notices.txt");

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: Boolean(ok), detail });
  if (!ok) console.error(`✗ ${name}${detail ? ` — ${detail}` : ""}`);
  else console.log(`✓ ${name}`);
};
const sha256 = (path) => createHash("sha256").update(readFileSync(path)).digest("hex");
const run = (cmd, args, opts = {}) => spawnSync(cmd, args, { encoding: "utf8", ...opts });

// ── 0. Precondition: a release binary exists (the drill never builds —
// building is the release pipeline's job, not a counted row's).
check("release gateway binary exists", existsSync(RELEASE_BIN), `missing ${RELEASE_BIN} — run: cargo build --release -p oxagent`);
if (!existsSync(RELEASE_BIN)) {
  console.log(JSON.stringify({ drill: "packaging-freshness", checks: results.length, failed: results.filter((r) => !r.ok).length }));
  process.exit(1);
}

// ── 1. bump-version.sh --check: the eight locations agree.
const bump = run(join(REPO_ROOT, "scripts", "bump-version.sh"), ["--check"]);
check("bump-version --check: all version locations agree", bump.status === 0, (bump.stdout || "").trim().slice(0, 120) || `exit ${bump.status}`);

// ── 2. prepare:gateway refreshes the bundle copy from the release binary.
const prep = run("npm", ["run", "prepare:gateway", "--silent"], { cwd: APP_ROOT });
check("prepare:gateway runs clean", prep.status === 0, (prep.stderr || "").split("\n").filter(Boolean).slice(-2).join(" | ").slice(0, 200));

// ── 3. Desktop bundle ≡ gateway binary (byte-identical).
const bundleOk = existsSync(BUNDLED_BIN);
check("bundled gateway binary exists", bundleOk, `missing ${BUNDLED_BIN}`);
if (bundleOk) {
  const releaseHash = sha256(RELEASE_BIN);
  const bundledHash = sha256(BUNDLED_BIN);
  check("desktop bundle ≡ gateway binary (sha256)", releaseHash === bundledHash,
    releaseHash === bundledHash ? bundledHash.slice(0, 16) : `release=${releaseHash.slice(0, 16)} bundled=${bundledHash.slice(0, 16)} — the desktop app would spawn a STALE gateway`);
  check("bundled binary is executable", (statSync(BUNDLED_BIN).mode & 0o111) !== 0);
}

// ── 4. The bundled third-party notices shipped alongside it.
check("third-party notices bundled", existsSync(NOTICES) && statSync(NOTICES).size > 0);

const failed = results.filter((r) => !r.ok).length;
console.log(JSON.stringify({ drill: "packaging-freshness", checks: results.length, failed }));
if (failed) { console.error("LIVE VALIDATION FAILED"); process.exit(1); }
console.log("LIVE VALIDATION PASSED");
