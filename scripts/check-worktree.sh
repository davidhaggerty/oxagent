#!/usr/bin/env bash
# Refuse to let the primary checkout become an edit surface (AGENTS.md
# "Worktree first").
#
# A linked worktree keeps its git dir under the primary checkout's
# `.git/worktrees/<name>`, so `--git-dir` and `--git-common-dir` resolve to the
# same place ONLY in the primary checkout. That is the test below — no path
# constants, so it works for any clone and any worktree name.
#
# Usage: scripts/check-worktree.sh [--warn]
#   (default) exit 1 when the primary checkout is dirty
#   --warn print the same finding, exit 0 (operator convenience)
#
# Clean primary checkout: fine (it is a build target; read-only is the point).
# Linked worktree: fine, dirty or not — that is where work belongs.
set -euo pipefail

warn_only=0
case "${1:-}" in
--warn) warn_only=1 ;;
--help | -h)
    sed -n '2,15p' "$0"
    exit 0
    ;;
"") ;;
*)
    echo "check-worktree: unknown argument '$1' (use --warn or nothing)." >&2
    exit 2
    ;;
esac

# A check that cannot inspect the repo must not report clean.
if ! git_dir="$(git rev-parse --git-dir 2>/dev/null)"; then
    echo "check-worktree: not inside a git checkout — refusing to report a check that did not run." >&2
    exit 2
fi
common_dir="$(git rev-parse --git-common-dir)"
git_dir="$(cd "$git_dir" && pwd -P)"
common_dir="$(cd "$common_dir" && pwd -P)"
# `rev-parse --abbrev-ref HEAD` dies on an unborn branch (a fresh `git init`), so
# read the symbolic ref and fall back to a detached short sha, never to a crash.
branch="$(git symbolic-ref --short -q HEAD || git rev-parse --short HEAD 2>/dev/null || echo '(no commits yet)')"

if [ "$git_dir" != "$common_dir" ]; then
    echo "check-worktree: ok — linked worktree at $(pwd -P) ($branch)"
    exit 0
fi

dirty="$(git status --porcelain)"
if [ -z "$dirty" ]; then
    echo "check-worktree: ok — primary checkout is clean and read-only ($branch)"
    exit 0
fi

cat >&2 <<EOF
check-worktree: the PRIMARY checkout is dirty on branch '$branch'.

The primary checkout ($(pwd -P)) is a build target, never an edit surface
(AGENTS.md → "Worktree first"). Every change — code and docs — belongs in a
worktree off origin/main:

    git fetch origin
    git worktree add .oxagent/worktrees/<name> -b <branch> origin/main

Then move the edits there (\`git diff > /tmp/wip.patch\` in this checkout,
\`git apply\` in the worktree) and leave this tree clean. Uncommitted work here
is another session's WIP until proven otherwise; never switch, stash, or
discard it to make this check pass.

Dirty paths (first 20):
EOF
printf '%s\n' "$dirty" | sed -n '1,20p' >&2

if [ "$warn_only" -eq 1 ]; then
    exit 0
fi
exit 1
