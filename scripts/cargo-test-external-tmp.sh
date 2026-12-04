#!/usr/bin/env bash
# Run cargo with TMPDIR pointed at a scratch root that is NOT the per-user
# temp directory every other app shares.
#
# `std::env::temp_dir()` resolves to the per-user TMPDIR, which on macOS sits on
# the internal volume. Build and test junk is the least valuable byte on the
# machine, so it is the one that should not compete for that space. The default
# scratch root sits beside the checkout; set OXAGENT_TEST_SCRATCH_ROOT to place
# it on a separate volume.
#
# It is a wrapper rather than a committed `[env]` block on purpose: a hardcoded
# TMPDIR in the manifest would break any machine without that path available.
# Nothing here changes whether residue is cleaned — the guards in
# `shared::test_artifacts` own that — this only changes where it lands while a
# test runs.
#
# Usage: scripts/cargo-test-external-tmp.sh test -p gateway
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SCRATCH_ROOT="${OXAGENT_TEST_SCRATCH_ROOT:-$REPO_ROOT/../oxagent-test-tmp}"

if ! mkdir -p "$SCRATCH_ROOT" 2>/dev/null; then
  echo "cargo-test-external-tmp: cannot use $SCRATCH_ROOT; running with the inherited TMPDIR" >&2
  exec cargo "$@"
fi

export TMPDIR="$SCRATCH_ROOT"
exec cargo "$@"