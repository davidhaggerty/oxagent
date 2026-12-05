#!/usr/bin/env bash
# Dependency advisory gate: fail when a lockfile in this repository carries a
# known high or critical vulnerability. A Rust finding is only acceptable when
# `.cargo/audit.toml` records a written reason it cannot reach a shipped binary
# — the list is the audit, so an entry without a live reason is a finding to fix
# rather than silence. The frontend half has no exception list: every package in
# the app's tree is one the frontend build runs, so a transitive advisory is
# fixed by an "overrides" pin in apps/oxagent-desktop-tauri/package.json.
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
#
# Two Cargo lockfiles, because the desktop shell is its own Cargo project:
# scanning only the workspace would leave everything the app ships unaudited.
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

# The third lockfile is the frontend's: vite and the Tauri CLI build and ship the
# app's web UI, so its advisories are this repository's advisories. Neither
# Cargo scan would see them — a dependency tree nobody audited is exactly how a
# critical advisory sits in a build log for weeks.
#
# `--audit-level=high` fails on high and critical and still prints the moderate
# and low counts, so a smaller advisory stays visible without failing a change:
# these are build-time packages with no runtime footprint in the shipped app.
if ! command -v npm >/dev/null 2>&1; then
    echo "check-deps: npm is not installed, so the frontend lockfile is unaudited." >&2
    echo "  Install Node.js (engines in apps/oxagent-desktop-tauri/package.json)." >&2
    exit 1
fi
echo "check-deps: scanning frontend (apps/oxagent-desktop-tauri/package-lock.json)"
if ! (cd apps/oxagent-desktop-tauri && npm audit --audit-level=high); then
    echo >&2
    echo "check-deps: frontend dependency advisory check failed." >&2
    echo "  Bump the dependency, or pin the patched release under \"overrides\" in" >&2
    echo "  apps/oxagent-desktop-tauri/package.json — then rerun npm install so" >&2
    echo "  the lockfile records the pin." >&2
    exit 1
fi
