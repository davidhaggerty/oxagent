// Tooling-health pin. scripts/ is its own tooling surface — npm scripts and
// .mjs files — and nothing else checks it: a renamed drill, a moved script,
// or a syntax error in a rarely-run .mjs sits undetected until someone runs
// it.
// Two assertions:
//   1. every file path referenced by an npm script exists in the app tree;
//   2. every .mjs under scripts/ (including drills) parses via node --check.

import { describe, it, expect } from "vitest";
import { readFileSync, readdirSync, statSync, existsSync } from "node:fs";
import { join, dirname } from "node:path";
import { availableParallelism } from "node:os";
import { execFile } from "node:child_process";

const appRoot = dirname(process.cwd());
const pkg = JSON.parse(readFileSync(join(process.cwd(), "package.json"), "utf8"));

function scriptFiles() {
  const files = [];
  const walk = (dir) => {
    for (const entry of readdirSync(dir)) {
      const full = join(dir, entry);
      if (statSync(full).isDirectory()) walk(full);
      else if (entry.endsWith(".mjs")) files.push(full);
    }
  };
  walk(join(process.cwd(), "scripts"));
  return files;
}

// `node --check` costs one full process spawn per file — ~70 ms idle, several
// hundred ms beside a compiling workspace — so the census runs through a
// bounded pool: spawn cost sets the wall clock, and a serial sweep of 120+ files
// measured 35 s on a loaded machine against a 30 s budget.
const CHECK_CONCURRENCY = Math.max(1, Math.min(8, availableParallelism()));

function parseCheck(file) {
  return new Promise((resolve) => {
    execFile(process.execPath, ["--check", file], { timeout: 15_000 }, (error, _stdout, stderr) => {
      if (!error) return resolve(null);
      const lines = String(stderr || error.message)
        .split("\n")
        .map((line) => line.trim())
        .filter(Boolean);
      const detail = (lines.find((line) => line.includes("Error")) ?? lines[0] ?? "").slice(0, 120);
      resolve(`${file.split("/scripts/")[1]}: ${detail}`);
    });
  });
}

async function parseFailures(files) {
  const broken = [];
  let next = 0;
  const lane = async () => {
    while (next < files.length) {
      const failure = await parseCheck(files[next++]);
      if (failure) broken.push(failure);
    }
  };
  await Promise.all(Array.from({ length: Math.min(CHECK_CONCURRENCY, files.length) }, lane));
  return broken.sort();
}

describe("tooling health", () => {
  it("every file referenced by an npm script exists", () => {
    const missing = [];
    for (const [name, cmd] of Object.entries(pkg.scripts || {})) {
      for (const m of cmd.matchAll(/([\w./@-]+\.(?:mjs|js|sh))\b/g)) {
        const file = m[1];
        if (file.startsWith("node_modules")) continue;
        if (!existsSync(join(process.cwd(), file))) missing.push(`${name}: ${file}`);
      }
    }
    expect(missing, `npm scripts reference missing files: ${missing.join("; ")}`).toEqual([]);
  });

  // One spawn per file, so the budget is sized to the 120+ file census beside a
  // loaded machine — not to a unit-test slice.
  it("every .mjs under scripts/ parses (node --check)", async () => {
    const files = scriptFiles();
    expect(files.length).toBeGreaterThan(40); // census sanity: the tooling surface stayed non-trivial
    const broken = await parseFailures(files);
    expect(broken, `scripts with syntax errors: ${broken.join("; ")}`).toEqual([]);
  }, 120_000);
});
