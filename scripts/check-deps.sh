#!/usr/bin/env bash
# Dependency advisory gate: fail when a crate in Cargo.lock carries a known
# vulnerability. A finding is only acceptable when `.cargo/audit.toml` records a
# written reason it cannot reach a shipped binary — the list is the audit, so an
# entry without a live reason is a finding to fix rather than silence.
#
# Local checks are the gate (AGENTS.md); CI runs this same script so a stale
# lockfile cannot pass unnoticed.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if ! cargo audit --version >/dev/null 2>&1; then
    echo "check-deps: cargo-audit is not installed." >&2
    echo "  cargo install cargo-audit --locked" >&2
    exit 1
fi

# `--deny warnings` is deliberate: every unmaintained or yanked crate is either
# ignored with a reason in .cargo/audit.toml or it fails here. Report-only would
# let new drift accumulate invisibly.
# `--deny warnings` is deliberate: every unmaintained or yanked crate is either
# ignored with a reason in .cargo/audit.toml or it fails here. Report-only would
# let new drift accumulate invisibly.
#
# Two lockfiles, because the desktop shell is its own Cargo project: scanning
# only the workspace would leave everything the app ships unaudited.
audit_lockfile() {
    local label="$1" lockfile="$2"
    echo "check-deps: scanning $label ($lockfile)"
    if ! cargo audit --deny warnings --file "$lockfile"; then
        echo >&2
        echo "check-deps: dependency advisory check failed for $label." >&2
        echo "  Fix by upgrading the crate, or record why it cannot reach a" >&2
        echo "  shipped binary in .cargo/audit.toml (keep the reason current)." >&2
        return 1
    fi
}

audit_lockfile "workspace" "Cargo.lock" || exit 1
audit_lockfile "desktop shell" "apps/oxagent-desktop-tauri/src-tauri/Cargo.lock" || exit 1
