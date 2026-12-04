#!/usr/bin/env bash
# Durable-memory hygiene gate.
#
# The two memory tiers are injected into every run on this machine and decay
# the same way: they get written as changelogs instead of contracts, and they
# freeze volatile numbers that the next release silently invalidates. The repo
# already gates that failure mode in code comments (`check-comments.sh`); this
# is the same rule for memory.
#
# Flags, per line:
#   * history narration — "used to", "no longer", "previously", "as of <date>",
#     "until #1234", "this corrects the older…". State the constraint in the
#     present tense; the reader needs the rule, not the migration.
#   * volatile numbers — a bare byte/budget/gate figure next to a cap-ish word
#     ("17999 of 18000", "3 tests fail", "version 0.4.300"). Re-derive those; a
#     stored number is wrong the moment the code moves and nothing notices.
#   * bare issue/PR references (#1234, v0.4.300) — they resolve for whoever has
#     the git history and for nobody else.
#
# The workspace tier is also checked against the product's injection budget. It
# is injected whole or not at all, so content past that cap is stored and never
# read: a file that regrows past it drops its tail from every context build with
# nothing to notice. The budget is read from the Rust constant rather than
# restated here, so the gate and the product cannot drift apart.
#
# Usage:
#   scripts/check-memory-hygiene.sh                 # both tiers (workspace + user)
#   scripts/check-memory-hygiene.sh <file>...       # explicit files
#
# The workspace tier is gitignored, so a failure here is a nudge to curate, not
# a CI gate on tracked source. Exit status is 1 when anything is flagged.

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# The user tier: the managed machine-notes section only. Everything above that
# heading is the operator's own prose and is none of this script's business.
USER_TIER="${USER_TIER_FILE:-$HOME/.agents/AGENTS.md}"
MACHINE_HEADING="## Machine notes (OxAgent)"

# Patterns that mark a line as history rather than contract. Each is a
# description, not a word list for its own sake: the grep is deliberately
# narrow so a legitimate present-tense sentence survives.
HISTORY_PATTERN='(used to|no longer|previously|as of [0-9]{4}-[0-9]{2}|until #[0-9]+|this corrects the older|has been (fixed|renamed|moved))'

# A cap-ish measurement: a number bound to a unit or a cap word, including the
# article forms ("17999 of an 18000-byte gate") and the stale-baseline shape
# ("3 tests that fail"). Deliberately narrow — a bare count like "3 crates" is
# ordinary prose, so only the failure/cap readings are flagged.
VOLATILE_PATTERN='([0-9][0-9,]{2,}[0-9] (of|in|out of|/) (an |a )?[0-9]|[0-9][0-9,]{2,} (chars|bytes|KiB|KB|tests?|files?|sections) (fail|failed|cap|limit|hold|of)|[0-9]+ (tests?|crates?|files?) that (fail|failed)|(cap|budget|limit) of (an |a )?[0-9]|[0-9,]{3,} (char|byte|KiB|KB) (cap|budget|limit)|version \*?\*?[0-9]+\.[0-9]+\.[0-9]+)'

# A bare change reference.
REFERENCE_PATTERN='(#[0-9]{3,}|\bv[0-9]+\.[0-9]+\.[0-9]+\b)'

failures=0

# Strip the Markdown furniture so a pattern match is about the sentence.
strip_furniture() {
  sed -e 's/^[[:space:]]*[-*+] //' -e 's/^[[:space:]]*#\+[[:space:]]*//' \
      -e 's/`//g' -e 's/\*\*//g'
}

check_file() {
  local file="$1"
  local label="$2"
  [ -f "$file" ] || return 0
  local content
  content="$(cat "$file")"
  # The user tier is checked from its managed heading down; the workspace tier
  # is the model's own curated file, checked whole.
  if [ "$label" = "user tier (managed section)" ]; then
    content="$(printf '%s\n' "$content" | awk -v heading="$MACHINE_HEADING" '
      index($0, heading) { inside = 1; next }
      inside && /^## / { inside = 0 }
      inside { print }
    ')"
    [ -n "$content" ] || return 0
  fi

  local temp
  temp="$(mktemp)"
  printf '%s\n' "$content" | strip_furniture | grep -n. >"$temp" || true

  local line_no line
  while IFS= read -r line; do
    line_no="${line%%:*}"
    line="${line#*:}"
    if printf '%s' "$line" | grep -Eqi "$HISTORY_PATTERN"; then
      echo "$label:$line_no: history narration — state the constraint in the present tense:" >&2
      echo "    $line" >&2
      failures=$((failures + 1))
    fi
    if printf '%s' "$line" | grep -Eqi "$VOLATILE_PATTERN"; then
      echo "$label:$line_no: volatile measurement — re-derive it or store the rule it supports:" >&2
      echo "    $line" >&2
      failures=$((failures + 1))
    fi
    if printf '%s' "$line" | grep -Eq "$REFERENCE_PATTERN"; then
      echo "$label:$line_no: bare change reference — the fact it points at is what a reader needs:" >&2
      echo "    $line" >&2
      failures=$((failures + 1))
    fi
  done <"$temp"
  rm -f "$temp"
}

# The workspace tier is injected whole or not at all, so the number that matters
# is the product's injection cap, not its save cap.
injection_budget() {
  local source="$REPO_ROOT/crates/agent/src/project_memory_tools.rs"
  [ -f "$source" ] || return 0
  sed -n 's/.*MAX_PROJECT_MEMORY_INJECTION_CHARS: usize = \([0-9_]*\).*/\1/p' "$source" \
    | tr -d '_' | head -1
}

check_injection_budget() {
  local file="$1"
  local budget chars
  budget="$(injection_budget)"
  [ -n "$budget" ] || return 0
  [ -f "$file" ] || return 0
  # `wc -m` counts BYTES under a C locale, which over-reports a file carrying
  # multibyte characters; the product counts `chars()`, so force a UTF-8 locale
  # and fall back to a byte count (conservative: it can only flag earlier).
  chars="$(LC_ALL="${MEMORY_HYGIENE_LOCALE:-en_US.UTF-8}" wc -m <"$file" 2>/dev/null | tr -d ' ')"
  case "$chars" in
    '' | *[!0-9]*) chars="$(wc -c <"$file" | tr -d ' ')" ;;
  esac
  if [ "$chars" -gt "$budget" ]; then
    echo "workspace memory: $chars chars exceeds the $budget-char injection budget —" >&2
    echo "    content past it is stored but never read. Curate the file to fit." >&2
    failures=$((failures + 1))
  fi
}

if [ "$#" -gt 0 ]; then
  for file in "$@"; do
    check_file "$file" "$file"
  done
else
  check_file "$REPO_ROOT/.oxagent/project-memory.md" "workspace memory"
  check_injection_budget "$REPO_ROOT/.oxagent/project-memory.md"
  check_file "$USER_TIER" "user tier (managed section)"
fi

if [ "$failures" -gt 0 ]; then
  echo "" >&2
  echo "$failures memory-hygiene finding(s). Durable memory states present-tense" >&2
  echo "constraints and inside the injection budget; volatile numbers and" >&2
  echo "migration history belong in durable project notes, which is where" >&2
  echo "re-derivation happens." >&2
  exit 1
fi

echo "memory hygiene ok: no history narration, volatile measurements, or bare change references; workspace memory fits the injection budget"