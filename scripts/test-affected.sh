#!/usr/bin/env bash
# Affected-scope verification: run fmt + arch + check + clippy + test for ONLY
# the workspace crates affected by the current diff (reverse-dependency
# closure over the cargo graph), and the desktop Vitest suite only when
# frontend files changed.
#
# This is the fast iteration tier. The full local pipeline from
# AGENTS.md (Development Rule 3) remains the merge gate — this script never
# replaces it; it makes the inner loop cheap between full runs.
#
# Usage:
#   scripts/test-affected.sh             # diff working tree vs merge-base with main
#   scripts/test-affected.sh --base REF  # diff vs an explicit base (e.g. origin/main)
#   scripts/test-affected.sh --all       # everything (cargo + npm), no scoping
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

BASE=""
MODE=diff
while [[ $# -gt 0 ]]; do
  case "$1" in
    --base) BASE="$2"; shift 2 ;;
    --all) MODE=all; shift ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

# ── 1. Cheap universal gates (always run: fast, crate-independent) ──────────
echo "==> cargo fmt --all --check"
cargo fmt --all -- --check
echo "==> architecture enforcement"
bash scripts/check-architecture.sh --enforce all
echo "==> AGENTS.md size guard"
bash scripts/check-agents-md-size.sh

# ── 2. Collect changed files ────────────────────────────────────────────────
if [[ "$MODE" == all ]]; then
  AFFECTED="$(cargo metadata --no-deps --format-version 1 | python3 -c \
    'import json,sys; print(" ".join(p["name"] for p in json.load(sys.stdin)["packages"]))')"
  FRONTEND_CHANGED=1
else
  if [[ -z "$BASE" ]]; then
    BASE="$(git merge-base HEAD main 2>/dev/null || echo main)"
  fi
  CHANGED="$( { git diff --name-only "$BASE" -- 2>/dev/null; git diff --name-only HEAD --; git status --porcelain | awk '$1 == "??" {print $2}'; } | sort -u | grep -v '^$' || true)"

  if [[ -z "$CHANGED" ]]; then
    echo "==> no changes detected vs $BASE — nothing to scope. (Use --all to run everything.)"
    exit 0
  fi

  # Map files → owning workspace packages via manifest dir prefixes, then
  # close over reverse dependencies (dev-deps included: test crates rebuild).
  AFFECTED="$(python3 - "$CHANGED" <<'PY'
import json, os, subprocess, sys

changed = sys.argv[1].splitlines()
root = subprocess.check_output(
    ["git", "rev-parse", "--show-toplevel"], text=True).strip()
meta = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--no-deps", "--format-version", "1"]))
members = {p["name"]: p for p in meta["packages"]}

# manifest dir for each member (repo-relative), longest-prefix match wins
dirs = sorted(
    ((os.path.relpath(p["manifest_path"].rsplit("/", 1)[0], root), name)
     for name, p in members.items()),
    key=lambda t: -len(t[0]))
touched = set()
for path in changed:
    if not path.endswith((".rs", ".toml", ".sql", ".js", ".ts", ".json", ".md", ".sh", ".py")):
        continue
    for d, name in dirs:
        if path == d or path.startswith(d + "/"):
            touched.add(name)
            break

# full metadata for dependency edges (workspace-internal only)
full = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--format-version", "1"]))
names = set(members)
rdeps = {name: set() for name in names}  # name -> packages that depend on name
for pkg in full["packages"]:
    if pkg["name"] not in names:
        continue
    for dep in pkg["dependencies"]:
        if dep["name"] in names:
            rdeps[dep["name"]].add(pkg["name"])

# reverse closure from the touched set
affected, queue = set(touched), list(touched)
while queue:
    cur = queue.pop()
    for dep in rdeps.get(cur, ()):
        if dep not in affected:
            affected.add(dep)
            queue.append(dep)
print(" ".join(sorted(affected)))
PY
)"
  FRONTEND_CHANGED=0
  while IFS= read -r f; do
    case "$f" in
      apps/oxagent-desktop-tauri/*) FRONTEND_CHANGED=1 ;;
    esac
  done <<< "$CHANGED"
fi

# ── 3. Scoped cargo gates ───────────────────────────────────────────────────
if [[ -n "${AFFECTED// /}" ]]; then
  echo "==> affected crates: $AFFECTED"
  PKGS=()
  for p in $AFFECTED; do PKGS+=(-p "$p"); done
  echo "==> cargo check (affected)"
  cargo check "${PKGS[@]}"
  echo "==> cargo clippy --all-targets (affected)"
  cargo clippy "${PKGS[@]}" --all-targets -- -D warnings
  echo "==> cargo test (affected)"
  cargo test "${PKGS[@]}"
else
  # A diff that touches Rust sources but maps to zero workspace crates means
  # the scoping logic is broken — fail loudly instead of skipping the gates.
  if grep -qE '^(crates|apps)/.*\.(rs|toml|sql)$' <<< "$CHANGED"; then
    echo "ERROR: Rust files changed but no affected crates were computed — scoping bug." >&2
    exit 1
  fi
  echo "==> no Rust crates affected"
fi

# ── 4. Desktop suite, only when the frontend changed ────────────────────────
if [[ "$FRONTEND_CHANGED" == 1 ]]; then
  echo "==> desktop npm test (frontend changed)"
  (cd apps/oxagent-desktop-tauri && npm test)
else
  echo "==> desktop npm test skipped (no frontend changes)"
fi

echo "==> affected-scope verification passed"
