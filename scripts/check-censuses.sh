#!/bin/bash
# Every census in scripts/, in one command, with every exit code named.
#
# The loop's gate used to run the self-tests inline in its own harness and
# summarise them by hand — which misread `width-weight-census.py=1` as green
# For six consecutive cycles. A summary is a claim about a
# log, so it has to be derived FROM the log; this script is that derivation:
# one row per instrument, the failing row named, and a non-zero exit when any
# row fails, so a caller cannot restate it as green by accident.
#
# Usage:
#   scripts/check-censuses.sh self-tests + the pinned ratchets
#   scripts/check-censuses.sh --with-clones also the clone ratchet (runs cargo)
#
# The self-test list is DISCOVERED, not maintained: every script in `scripts/`
# that mentions `--self-test` is one, so a new census joins the gate by being
# written. The ratchets are named explicitly because each takes a flag and a
# budget that is a decision, not a discovery.
set -o pipefail
cd "$(dirname "$0")/.." || exit 1

with_clones=0
for argument in "$@"; do
  case "$argument" in
    --with-clones) with_clones=1 ;;
    *)
      echo "unknown flag: $argument" >&2
      exit 2
      ;;
  esac
done

failures=0
rows=0

# row <label> <command...> — run it, print one aligned row, count a failure.
row() {
  local label="$1"
  shift
  local output status tail
  output=$("$@" 2>&1)
  status=$?
  rows=$((rows + 1))
  tail=$(printf '%s\n' "$output" | grep -v '^$' | tail -1)
  if [ "$status" -eq 0 ]; then
    printf 'ok    %-34s %s\n' "$label" "${tail:0:90}"
  else
    failures=$((failures + 1))
    printf 'FAIL  %-34s %s\n' "$label" "${tail:0:90}"
    # The failing row's own output, indented, so the reason travels with it.
    printf '%s\n' "$output" | grep -v '^$' | tail -8 | sed 's/^/        /'
  fi
}

# row_grep <label> <pattern> <command...> — as `row`, but the row shows the
# line that carries the number instead of whatever happened to print last.
row_grep() {
  local label="$1"
  local pattern="$2"
  shift 2
  local output status tail
  output=$("$@" 2>&1)
  status=$?
  rows=$((rows + 1))
  tail=$(printf '%s\n' "$output" | grep -E -- "$pattern" | tail -1)
  [ -n "$tail" ] || tail=$(printf '%s\n' "$output" | grep -v '^$' | tail -1)
  if [ "$status" -eq 0 ]; then
    printf 'ok    %-34s %s\n' "$label" "${tail:0:90}"
  else
    failures=$((failures + 1))
    printf 'FAIL  %-34s %s\n' "$label" "${tail:0:90}"
    printf '%s\n' "$output" | grep -v '^$' | tail -8 | sed 's/^/        /'
  fi
}

echo "=== census self-tests"
for script in scripts/*.py; do
  grep -q -- '--self-test' "$script" || continue
  name=$(basename "$script")
  row "$name --self-test" python3 "$script" --self-test
done

echo
echo "=== pinned ratchets"
row_grep "sleep synchronizers (0)" 'synchronizer:' \
  python3 scripts/sleep-census.py --max-synchronizers 0
row_grep "dead functions, span 8 (0)" 'functions over' \
  python3 scripts/dead-code-census.py --max-dead 0
row_grep "dead functions, span 3 (0)" 'functions over' \
  python3 scripts/dead-code-census.py --min-span 3 --max-dead 0
row_grep "dead frontend modules (0)" 'orphan' \
  python3 scripts/dead-module-census.py --max-orphans 0
row_grep "old product names (0)" 'finding' \
  python3 scripts/name-drift-census.py --max-findings 0
row_grep "dangling scratch refs (0)" 'finding' \
  python3 scripts/dangling-scratch-refs.py --max-findings 0
# Backlog ratchet: the desktop shell still carries history-narrating comments.
# Retire some, lower the budget.
row_grep "comment narration (<=76)" 'finding' \
  python3 scripts/comment-narration-census.py --max-findings 76
if [ "$with_clones" -eq 1 ]; then
  echo "  (running the nursery lint for the clone ratchet — this compiles)"
  if cargo clippy --workspace --all-targets --message-format=json -- \
      -W clippy::redundant_clone > /tmp/census-clones.json 2>/dev/null; then
    row_grep "graded clones (0 ungraded)" 'ungraded:' \
      python3 scripts/memory-census.py --clippy-json /tmp/census-clones.json \
      --max-ungraded 0
  else
    failures=$((failures + 1))
    printf 'FAIL  %-34s %s\n' "clippy redundant-clone pass" "cargo clippy failed"
  fi
else
  echo "  graded clones: skipped (pass --with-clones to run the clippy pass)"
fi

echo
if [ "$failures" -ne 0 ]; then
  echo "censuses: $failures of $rows rows FAILED"
  exit 1
fi
echo "censuses: $rows rows, all green"
