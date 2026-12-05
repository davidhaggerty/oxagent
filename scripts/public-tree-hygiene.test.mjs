import { test } from "node:test";
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

// Publication hygiene: the mirror ships the tree as it stands, so working
// material must not ride along. A loop constitution, a loop ledger, or the
// operator's own machine paths are bookkeeping rather than product — a test or
// drill that points at one hands every reader a dead end.

const repo = resolve(fileURLToPath(new URL("..", import.meta.url)));

const SKIP_DIRS = new Set([
  ".git", ".oxagent", "node_modules", "target", "dist", "build", "vendor",
  "playwright-report", "test-results", "fixtures",
  // Byte-compiled check helpers embed the absolute checkout path they were
  // built from, so a machine that ran the Python gates carries operator paths
  // in generated files — generated output, never shipped material.
  "__pycache__",
]);
const self = fileURLToPath(import.meta.url);

const SKIP_FILES = /\.(png|jpe?g|gif|webp|ico|pdf|zip|gz|woff2?|ttf|mp3|wav|mp4)$/i;

const FORBIDDEN = [
  [/crucial_x9_pro/, "the operator's external build drive"],
  [/\/Users\/dhaggerty/, "the operator's home directory"],
  [/\.oxagent\/(?:[\w-]*ledger[\w-]*\.md|ledgers)\b/, "a loop ledger under the gitignored .oxagent state"],
  [/flywheel-ledger/, "a loop flywheel ledger"],
];

function* files(dir) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (entry.isDirectory()) {
      if (!SKIP_DIRS.has(entry.name)) yield* files(join(dir, entry.name));
      continue;
    }
    if (!entry.isFile() || SKIP_FILES.test(entry.name)) continue;
    const path = join(dir, entry.name);
    // This guard names the patterns it forbids, so it is not its own subject,
    // and a linked worktree's `.git` is a pointer file naming the primary path.
    if (path === self || entry.name === ".git") continue;
    yield path;
  }
}

test("no shipped file points at a loop ledger or an operator machine path", () => {
  const hits = [];
  for (const path of files(repo)) {
    const text = readFileSync(path, "utf8");
    for (const [pattern, why] of FORBIDDEN) {
      if (pattern.test(text)) hits.push(`${relative(repo, path)} -> ${why}`);
    }
  }
  assert.deepEqual(hits, [], `working material in the published tree:\n${hits.join("\n")}`);
});

// Working shorthand from a private run ledger reads as noise to every other
// reader: a finding id or a cycle number points at bookkeeping that was never
// shipped. The constraint sentence beside it is what has to survive.
test("no internal run label survives in the shipped tree", () => {
  const internal = /\bdogfood\b(?!ing)|\bcycle[ -]?\d+\b/i;
  const hits = [];
  for (const path of files(repo)) {
    // A changelog is the one place history belongs.
    if (path.endsWith("CHANGELOG.md")) continue;
    const text = readFileSync(path, "utf8");
    if (internal.test(text)) hits.push(relative(repo, path));
  }
  assert.deepEqual(hits, [], `internal run labels in the published tree:\n${hits.join("\n")}`);
});

test("no loop constitution lives at the repo root", () => {
  const loops = readdirSync(repo).filter((name) => name.endsWith("-loop.md"));
  assert.deepEqual(loops, [], "loop constitutions are working material, not product");
});
