#!/usr/bin/env bash
# Test suites mint per-test workspaces and config stand-ins under
# std::env::temp_dir(). Each mint is owned by a guard in
# crates/shared/src/test_artifacts.rs that deletes it on Drop, so a run that
# finishes leaves nothing; this script is the backfill for residue of a run that
# was killed before its guards could drop, and for arbitrary roots — e.g. a
# TMPDIR that pointed into a project directory for months. Sweeps every prefix
# the suites mint, past an age cutoff, and prints what it took. --dry-run reports
# without deleting. Paths are matched only at the top level of each root and are
# the suites' generated names, so newline handling is not a concern.
set -euo pipefail

# The prefix list lives in one file, read here and by the Rust guard via
# include_str! — three hand-maintained copies drifted once already and stranded
# 605 dirs that nothing swept. Adding a suite prefix means adding it there.
PREFIX_FILE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/test-artifact-prefixes.txt"

PREFIXES=()
while IFS= read -r line; do
  case "$line" in
    ''|'#'*) continue ;;
  esac
  PREFIXES+=("$line")
done <"$PREFIX_FILE"

if [ "${#PREFIXES[@]}" -eq 0 ]; then
  echo "clean-test-tmp: no prefixes in $PREFIX_FILE" >&2
  exit 1
fi

usage() {
  echo "usage: clean-test-tmp.sh [--dry-run] [--all | --older-than-hours N] [roots...]" >&2
  echo "  roots default to \$TMPDIR (plus ./tmp when present)" >&2
  exit "${1:-0}"
}

HOURS=24
DRY_RUN=0
ROOTS=()
while [ $# -gt 0 ]; do
  case "$1" in
    --dry-run) DRY_RUN=1 ;;
    --all) HOURS=0 ;;
    --older-than-hours)
      [ $# -ge 2 ] || usage 1
      HOURS="$2"
      shift
      ;;
    -h|--help) usage 0 ;;
    *) ROOTS+=("$1") ;;
  esac
  shift
done
if [ "${#ROOTS[@]}" -eq 0 ]; then
  ROOTS=("${TMPDIR:-/tmp}")
  if [ -d "$PWD/tmp" ]; then
    ROOTS+=("$PWD/tmp")
  fi
fi

# Age cutoff as a -newermt date; BSD and GNU date spell it differently.
# --all drops the filter entirely (everything prefix-matched goes).
if date --version >/dev/null 2>&1; then
  CUTOFF_DATE="$(date -d "-${HOURS} hours" '+%Y-%m-%d %H:%M:%S')"
else
  CUTOFF_DATE="$(date -v-"${HOURS}"H '+%Y-%m-%d %H:%M:%S')"
fi
NEWERMT=()
if [ "$HOURS" -gt 0 ]; then
  # Stale = NOT modified since the cutoff; the Rust-side sweep's `modified <
  # cutoff` in reverse. Fresh artifacts of a live run are never candidates.
  NEWERMT=(! -newermt "$CUTOFF_DATE")
fi

FIND_NAME=()
for i in "${!PREFIXES[@]}"; do
  if [ "$i" -gt 0 ]; then
    FIND_NAME+=(-o)
  fi
  FIND_NAME+=(-name "${PREFIXES[$i]}*")
done

MATCHES_FILE="$(mktemp)"
trap 'rm -f "$MATCHES_FILE"' EXIT

TOTAL_COUNT=0
TOTAL_KIB=0
for root in "${ROOTS[@]}"; do
  if [ ! -d "$root" ]; then
    echo "skip (not a directory): $root"
    continue
  fi
  echo "== $root (older than ${HOURS}h) =="
  # shellcheck disable=SC2086 — empty NEWERMT must expand to nothing.
  find "$root" -maxdepth 1 \( "${FIND_NAME[@]}" \) ${NEWERMT[@]+"${NEWERMT[@]}"} -print0 \
    >"$MATCHES_FILE"
  # -print0 emits one trailing NUL per path, so the NUL count is the count.
  COUNT="$(tr -dc '\0' <"$MATCHES_FILE" | wc -c | tr -d ' ')"
  if [ "$COUNT" -eq 0 ]; then
    echo "  0 artifact(s)"
    continue
  fi
  KIB="$(xargs -0 du -sk <"$MATCHES_FILE" | awk '{ kib += $1 } END { printf "%d", kib }')"
  if [ "$DRY_RUN" -eq 0 ]; then
    xargs -0 rm -rf <"$MATCHES_FILE"
  fi
  if [ "$DRY_RUN" -eq 1 ]; then
    echo "  ${COUNT} artifact(s), ${KIB} KiB reclaimable"
  else
    echo "  ${COUNT} artifact(s), ${KIB} KiB removed"
  fi
  TOTAL_COUNT=$((TOTAL_COUNT + COUNT))
  TOTAL_KIB=$((TOTAL_KIB + KIB))
done

echo "----"
if [ "$DRY_RUN" -eq 1 ]; then
  echo "dry run: ${TOTAL_COUNT} artifact(s), $((TOTAL_KIB / 1024)) MiB reclaimable"
else
  echo "removed ${TOTAL_COUNT} artifact(s), reclaimed ~$((TOTAL_KIB / 1024)) MiB"
fi
