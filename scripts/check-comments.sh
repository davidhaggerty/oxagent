#!/usr/bin/env bash
# Flag history-narration comments in new diff lines (AGENTS.md "Comment policy").
# Usage: scripts/check-comments.sh [base-ref] | --staged | --all
#   base-ref diff against this ref (default: origin/main)
#   --staged diff the index instead (for pre-commit use)
#   --all [N]  check every comment in the tree; tolerate N findings (default 0)
set -euo pipefail
cd "$(dirname "$0")/.."

# The diff gate below cannot see narration that already shipped, so --all runs
# the census: one implementation of the policy, applied to the whole tree.
if [ "${1:-}" = "--all" ]; then
    exec python3 scripts/comment-narration-census.py --max-findings "${2:-0}"
fi

if [ "${1:-}" = "--staged" ]; then
    diff_cmd=(git diff --cached -U0)
else
    base="${1:-origin/main}"
    diff_cmd=(git diff "$base" -U0)
fi

# A comment check that cannot diff must not report clean: a shallow CI checkout
# has no `origin/main`, and the empty diff would read as a passing gate.
if [ "${1:-}" != "--staged" ] && ! git rev-parse --verify --quiet "${base}^{commit}" >/dev/null; then
    echo "check-comments: cannot resolve base ref '$base'." >&2
    echo "Fetch it or pass a ref that exists; refusing to report a check that did not run." >&2
    exit 2
fi

# Same pattern family as the 2026-09 sweep: history narration, date/version
# stamping, PR-speak. Kept here rather than imported so the guard is one file.
# Pathspec excludes `*/vendor/*`: a vendored third-party build is not ours to
# restyle, and its upstream comments must never gate our policy.
pat='previously|formerly|used to|no longer|once did|was renamed|renamed (from|to)|as of (19|20)[0-9]{2}|since v?[0-9]+\.[0-9]+|shipped (in|with|at)|landed in|added in|removed in|introduced in|deprecated in|fixed (in|on|by)|historically|(before|after) the rename|(pre|post)-rename|PR #|pull #|issue #|as discussed|per the review|turns out'

hits=$("${diff_cmd[@]}" -- '*.rs' '*.js' ':(exclude)*/vendor/*' \
    | grep -E '^\+' | grep -vE '^\+\+\+' \
    | grep -E "^[+][[:space:]]*(//|/\*|\*)" \
    | grep -Ei "$pat" || true)

if [ -n "$hits" ]; then
    echo "check-comments: history-narration comment(s) found in new lines:" >&2
    echo "$hits" >&2
    echo "Comments must state constraints of the current code — git log owns history." >&2
    echo "(False positive? Reword the comment so it doesn't read as changelog prose.)" >&2
    exit 1
fi
echo "check-comments: clean"
