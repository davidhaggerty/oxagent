#!/usr/bin/env bash
# One-command version bump across all eight tracked locations, run on every PR
# (the patch component counts merged work) and checked at release time.
#
# Why eight? The five manifests (workspace Cargo.toml, Tauri shell Cargo.toml,
# tauri.conf.json, package.json, package-lock.json) PLUS the two tracked
# lockfiles that carry the same version: the workspace Cargo.lock (one entry
# per workspace crate) and the standalone src-tauri Cargo.lock. Missing the
# lockfiles shipped a version-drift follow-up PR once (#330) — this script
# exists so that never happens again. AGENTS.md carries the version in its
# stack table and workspace-crate index (prose "version x.y.z"); it drifted to
# 0.3.137 once — it is the eighth tracked
# location.
#
# Usage:
#   scripts/bump-version.sh 0.5.3     # advance the patch for a PR
#   scripts/bump-version.sh --check   # verify all eight agree (no changes)
#
# The lockfile edits are plain version-line replacements (a version-only bump
# is exactly what cargo writes); run `cargo check --workspace` afterwards to
# confirm the tree is consistent.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MANIFEST="$ROOT/Cargo.toml"
TAURI_MANIFEST="$ROOT/apps/oxagent-desktop-tauri/src-tauri/Cargo.toml"
TAURI_CONF="$ROOT/apps/oxagent-desktop-tauri/src-tauri/tauri.conf.json"
PKG_JSON="$ROOT/apps/oxagent-desktop-tauri/package.json"
PKG_LOCK="$ROOT/apps/oxagent-desktop-tauri/package-lock.json"
LOCK="$ROOT/Cargo.lock"
TAURI_LOCK="$ROOT/apps/oxagent-desktop-tauri/src-tauri/Cargo.lock"
AGENTS_MD="$ROOT/AGENTS.md"

current_version() {
  sed -n 's/^version = "\([0-9][0-9]*\.[0-9][0-9]*\.[0-9][0-9]*\)"/\1/p' "$MANIFEST" | head -1
}

# --check: every location must carry the workspace version.
if [[ "${1:-}" == "--check" ]]; then
  V="$(current_version)"
  failures=()
  grep -q "^version = \"$V\"" "$TAURI_MANIFEST" || failures+=("$TAURI_MANIFEST")
  grep -q "\"version\": \"$V\"" "$TAURI_CONF" || failures+=("$TAURI_CONF")
  grep -q "\"version\": \"$V\"" "$PKG_JSON" || failures+=("$PKG_JSON")
  [[ "$(grep -c "\"version\": \"$V\"" "$PKG_LOCK")" -ge 2 ]] || failures+=("$PKG_LOCK (expected 2 occurrences)")
  grep -q "^version = \"$V\"" "$LOCK" || failures+=("$LOCK")
  grep -q "^version = \"$V\"" "$TAURI_LOCK" || failures+=("$TAURI_LOCK")
  grep -q "version $V" "$AGENTS_MD" || failures+=("$AGENTS_MD (prose version)")
  if [[ ${#failures[@]} -gt 0 ]]; then
    echo "version drift: $V expected in all eight locations, missing in:" >&2
    printf '  - %s\n' "${failures[@]}" >&2
    exit 1
  fi
  if [[ $# -gt 1 ]]; then
    python3 - "$V" "$2" <<'PYEOF'
import re
import sys

current, base = sys.argv[1:]
if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", base):
    sys.exit("expected a base version x.y.z")
if tuple(map(int, current.split("."))) <= tuple(map(int, base.split("."))):
    sys.exit(f"workspace version {current} must advance past {base}")
PYEOF
  fi
  echo "all eight version locations agree: $V"
  exit 0
fi

NEW="${1:?usage: scripts/bump-version.sh <x.y.z> | --check}"
if [[ ! "$NEW" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "invalid version: $NEW (want x.y.z)" >&2
  exit 2
fi
OLD="$(current_version)"
if [[ "$OLD" == "$NEW" ]]; then
  echo "already at $NEW" >&2
  exit 2
fi

sed -i '' "s/^version = \"$OLD\"/version = \"$NEW\"/" "$MANIFEST" "$TAURI_MANIFEST"

# Lockfile + JSON edits are NAME-SCOPED, never blanket version-line seds: a
# blanket sed rewrites every entry that happens to share the workspace's old
# version string (third-party crates and npm packages included), corrupting
# the lock with versions that don't match those entries' checksums and
# breaking every subsequent resolution. Name-scoped edits touch only the
# workspace's own entries; each pass fails loudly if it would rewrite nothing.
python3 - "$ROOT" "$OLD" "$NEW" <<'PYEOF'
import json
import re
import sys
from pathlib import Path

root, old, new = Path(sys.argv[1]), sys.argv[2], sys.argv[3]

def bump_cargo_lock(path: Path, crate_names: set) -> None:
    text = path.read_text()
    blocks = text.split("[[package]]")
    out = [blocks[0]]
    hits = 0
    for block in blocks[1:]:
        m = re.search(r'name = "([^"]+)"', block)
        if m and m.group(1) in crate_names:
            new_block, n = re.subn(
                rf'(\nversion = "){re.escape(old)}(")',
                rf"\g<1>{new}\g<2>",
                block,
                count=1,
            )
            hits += n
            block = new_block
        out.append(block)
    path.write_text("[[package]]".join(out))
    if hits == 0:
        sys.exit(f"{path}: no lock entry rewritten for {crate_names} — investigate")

# Workspace member crate names: every crates/*/Cargo.toml `name` plus the
# tauri shell's. Derived from the manifests so the list can't drift.
crate_names = set()
for manifest in [*root.glob("crates/*/Cargo.toml"), *root.glob("apps/*/src-tauri/Cargo.toml")]:
    m = re.search(r'^name = "([^"]+)"', manifest.read_text(), re.M)
    if m:
        crate_names.add(m.group(1))
crate_names.add("oxagent-desktop-tauri")

bump_cargo_lock(root / "Cargo.lock", crate_names)
bump_cargo_lock(
    root / "apps/oxagent-desktop-tauri/src-tauri/Cargo.lock",
    {"oxagent-desktop-tauri"},
)

# npm: only the root + packages[""] version keys — the two the lockfile
# itself maintains for the project (third-party packages keep their own).
pkg_lock = root / "apps/oxagent-desktop-tauri/package-lock.json"
data = json.loads(pkg_lock.read_text())
changed = 0
if data.get("version") == old:
    data["version"] = new
    changed += 1
pkgs = data.get("packages", {}).get("")
if pkgs and pkgs.get("version") == old:
    pkgs["version"] = new
    changed += 1
if changed:
    pkg_lock.write_text(json.dumps(data, indent=2) + "\n")
else:
    sys.exit("package-lock.json: root version keys not found at the old version")

# JSON manifests: tauri.conf.json + package.json carry one version key each.
for rel in ("apps/oxagent-desktop-tauri/src-tauri/tauri.conf.json", "apps/oxagent-desktop-tauri/package.json"):
    p = root / rel
    data = json.loads(p.read_text())
    if data.get("version") != old:
        sys.exit(f"{rel}: version is not {old} — investigate")
    data["version"] = new
    p.write_text(json.dumps(data, indent=2) + "\n")
PYEOF

# Prose version in AGENTS.md ("version x.y.z" in the stack table + crate
# index). The dots are escaped so the pattern is a literal version match.
sed -i '' "s/version ${OLD//./\\.}/version $NEW/g" "$AGENTS_MD"

echo "$OLD -> $NEW (8 locations)"
echo "next: git diff (expect version lines only) then cargo check --workspace"
