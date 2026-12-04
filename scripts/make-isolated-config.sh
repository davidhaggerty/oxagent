#!/usr/bin/env bash
# One source of truth for deriving an isolated gateway config from the example
# config (oxagent.toml is the schema's source of truth — we only repoint the
# paths/identity that must differ per environment).
#
# Used by:
#   - CI's a11y-audit job (scripts/make-isolated-config.sh --dir /tmp/oxagent-a11y)
#   - the live-validation drills
#     (apps/oxagent-desktop-tauri/scripts/drills/README.md)
#     (scripts/make-isolated-config.sh --dir /tmp/oxagent-drill --token <token>)
#
# All substitutions are anchored to the start of the line so substrings that
# merely CONTAIN a key are never clobbered — the classic trap is
# `max_sessions_per_workspace = 10`, which contains "workspace = " and gets
# destroyed by an unanchored s|workspace = .*|. (That bug was only caught in
# the drill derivation, which is why this script exists.)
#
# Usage:
#   scripts/make-isolated-config.sh [--dir DIR] [--token TOKEN]
#                                   [--port PORT] [--provider-port PORT]
#   --dir scratch dir for the gateway (default /tmp/oxagent-isolated)
#                    — workspace/ and memory.db live under it; the config is
#                    written to DIR/config.toml
#   --token gateway auth token (default: random per run — the
#                    gateway no longer has a built-in default token; pair it
#                    with OXMARK_GATEWAY_TOKEN for the drills/audit)
#   --port gateway listen port (default 18900 — deliberately NOT
#                    the operator-default 18789: a drill/CI gateway beside a
#                    running app gateway must never share its port. On macOS a
#                    specific-IP bind beside a wildcard holder does not fail —
#                    it silently steals the holder's localhost traffic, and
#                    the gateway's bind guard now refuses to boot in that
#                    overlap; keep this default off 18789 so lanes never trip
#                    it)
#   --provider-port fake-provider port in the Local profile's base_url
#                    (default 1234; the example config already points there)
# Prints the config path, then `OXMARK_GATEWAY_TOKEN=<token>` on stderr so a
# caller can source it. Idempotent.

set -euo pipefail

DIR="/tmp/oxagent-isolated"
TOKEN=""
PORT="18900"
PROVIDER_PORT="1234"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --dir) DIR="$2"; shift 2 ;;
    --token) TOKEN="$2"; shift 2 ;;
    --port) PORT="$2"; shift 2 ;;
    --provider-port) PROVIDER_PORT="$2"; shift 2 ;;
    *) echo "unknown flag: $1" >&2; exit 2 ;;
  esac
done

# No explicit token → generate one (32 hex chars from the OS RNG). Harnesses
# must never rely on a shared default secret.
if [[ -z "$TOKEN" ]]; then
  TOKEN="$(head -c16 /dev/urandom | od -An -tx1 | tr -d ' \n')"
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
mkdir -p "$DIR/workspace"

sed -e '/^\[gateway\]$/a\
web_ui = true
' \
    -e "s|^workspace = .*|workspace = \"$DIR/workspace\"|" \
    -e "s|^memory_path = .*|memory_path = \"$DIR/memory.db\"|" \
    -e "s|^# token = .*|token = \"$TOKEN\"|" \
    -e "s|^port = .*|port = $PORT|" \
    -e "s|^base_url = .*|base_url = \"http://localhost:$PROVIDER_PORT/v1\"|" \
    "$SCRIPT_DIR/../oxagent.toml" > "$DIR/config.toml"

# The example config carries the auth token only as a COMMENTED line inside
# [gateway.auth] ("# token = ..."); the generator flips that one line to a
# real token. The old anchor (`^token = `) matched nothing — the substitution
# silently no-opped and every derived fixture booted token-less (the gateway
# then generated a per-boot secret and every drill POST 401'd). Guard loudly
# so an oxagent.toml drift can never silently produce a token-less fixture.
if ! grep -q '^token = "' "$DIR/config.toml"; then
  echo "error: generated $DIR/config.toml has no [gateway.auth] token —" >&2
  echo "the '# token = ' anchor no longer matches oxagent.toml; update this generator." >&2
  exit 1
fi

# MCP fixture: a zero-dep stdio MCP server so drill
# runs exercise a real mcp__drill__ping row. Absolute path — the gateway
# spawns the server from wherever the run's workspace lives.
MCP_FIXTURE="$SCRIPT_DIR/../apps/oxagent-desktop-tauri/scripts/drills/mcp-fixture-server.mjs"
cat >> "$DIR/config.toml" <<EOF

[mcp]
enabled = true

[mcp.servers.drill]
command = "node"
args = ["$MCP_FIXTURE"]
EOF

echo "OXMARK_GATEWAY_TOKEN=$TOKEN" >&2
echo "$DIR/config.toml"
