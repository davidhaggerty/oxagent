#!/usr/bin/env bash
# install-mcp-config.sh — wire the code-index MCP server into Codex
# (.codex/config.toml) and ZCode (.zcode/config.json) from ONE canonical
# definition, so the two configs cannot drift.
#
# NOT needed for OxAgent itself: the native `repo_context` / `repo_symbols` /
# `repo_map` family is built into the product, always on the wire for
# git-workspace sessions (kill switch: `[agent.loop] repo_index = false`), and
# needs no uv, no Python, and no per-repo entry. Drop an
# `[mcp.servers.repo_index]` entry from an OxAgent config.toml if one is there
# — two indexes over one wire is redundant. ZCode/Codex/Cline still need this
# script; their wiring is unaffected.
#
# The server itself (.codex/repo_index_mcp.py) and its index database
# (.oxagent/codex-code-index.sqlite3) are shared by absolute path — all clients
# read/write the same DB, and the server refreshes the index before every query.
# The repo-local configs differ only in format, so this script is their
# single source of truth.
#
# Outputs:
#   .zcode/config.json      — ZCode (repo-local)
#   .codex/config.toml      — Codex (repo-local)
#   ~/.cline/...            — Cline (user-global, opt-in via --cline)
#
# Idempotent and merge-aware: re-running preserves any OTHER MCP servers (or
# config keys) already present and only rewrites the `repo_index` entry.
#
# Cline (VS Code) reads MCP config GLOBALLY, not per-project, so it is opt-in:
#   bash scripts/install-mcp-config.sh --cline
# adds a `repo_index` entry to Cline's user-global settings file too. Because
# the server's --workspace is an absolute path to THIS repo, that global entry
# is OxAgent-scoped — it will appear in every Cline workspace on this machine.
# Remove or re-scope it (re-run from the other repo) when working elsewhere.
#
# Usage:
#   bash scripts/install-mcp-config.sh            # Codex + ZCode (repo-local)
#   bash scripts/install-mcp-config.sh --cline    # also write Cline global config
# After running, restart each client so it reloads MCP servers.

set -euo pipefail

WITH_CLINE=0
for arg in "$@"; do
  case "$arg" in
    --cline) WITH_CLINE=1 ;;
    -h|--help)
      sed -n '2,30p' "$0"; exit 0 ;;
    *)
      echo "error: unknown argument '$arg' (expected: --cline)" >&2
      exit 1 ;;
  esac
done

# --- resolve repo root -------------------------------------------------------
ROOT="$(git rev-parse --show-toplevel 2>/dev/null || true)"
if [[ -z "${ROOT}" ]]; then
  echo "error: not inside a git repository (cannot resolve repo root)" >&2
  exit 1
fi

SCRIPT_PATH="${ROOT}/.codex/repo_index_mcp.py"
if [[ ! -f "${SCRIPT_PATH}" ]]; then
  echo "error: code-index server not found at ${SCRIPT_PATH}" >&2
  exit 1
fi

# --- resolve uv --------------------------------------------------------------
# Prefer the explicit Homebrew path (what the existing Codex config used), then
# fall back to whatever uv is on PATH. Fail clearly if neither is present.
UV=""
for candidate in "/opt/homebrew/bin/uv" "$(command -v uv 2>/dev/null || true)"; do
  if [[ -n "${candidate}" && -x "${candidate}" ]]; then
    UV="${candidate}"
    break
  fi
done
if [[ -z "${UV}" ]]; then
  echo "error: 'uv' not found. Install it (e.g. 'brew install uv') and re-run." >&2
  exit 1
fi

# --- write configs via one python pass (merge-aware) -------------------------
# Arguments: <root> <uv> <script_path> <with_cline:0|1>
python3 - "$ROOT" "$UV" "$SCRIPT_PATH" "$WITH_CLINE" <<'PY'
import json
import os
import sys
from pathlib import Path

root, uv, script_path, with_cline = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4] == "1"
timeout_sec = 30


def load_json_or_empty(path: Path) -> dict:
    """Read JSON from path; treat missing/empty/whitespace-only files as {}."""
    if not path.exists():
        return {}
    text = path.read_text()
    if not text.strip():
        return {}
    try:
        return json.loads(text)
    except json.JSONDecodeError as exc:
        sys.exit(f"error: {path} is not valid JSON: {exc}")


# --- canonical server definition (shared by all formats) ---------------------
ARGS = ["run", "--script", script_path, "--workspace", root]

# --- ZCode: .zcode/config.json ----------------------------------------------
# Strict schema: type/command/args/cwd/timeoutMs/enabled only. Absolute paths
# (config-file MCP servers do not expand ${...} templates). Merge so we never
# clobber other servers a user may have added.
zcode_path = Path(root) / ".zcode" / "config.json"
zcode_path.parent.mkdir(parents=True, exist_ok=True)
cfg = load_json_or_empty(zcode_path)
cfg.setdefault("mcp", {}).setdefault("servers", {})
cfg["mcp"]["servers"]["repo_index"] = {
    "type": "stdio",
    "command": uv,
    "args": ARGS,
    "cwd": root,
    "timeoutMs": timeout_sec * 1000,
    "enabled": True,
}
zcode_path.write_text(json.dumps(cfg, indent=2) + "\n")

# --- Codex: .codex/config.toml ----------------------------------------------
# TOML section-surgery: drop any existing [mcp_servers.repo_index] block, then
# append a freshly-rendered one. Preserves all other tables and comments.
codex_path = Path(root) / ".codex" / "config.toml"
codex_path.parent.mkdir(parents=True, exist_ok=True)
HEADER = "[mcp_servers.repo_index]"


def strip_existing_repo_index(text: str) -> str:
    lines = text.splitlines()
    out: list[str] = []
    skipping = False
    for line in lines:
        if line.strip().startswith("[") and not line.strip().startswith("[mcp_servers.repo_index]"):
            skipping = False
        if line.strip() == HEADER or line.strip().startswith("[mcp_servers.repo_index]"):
            skipping = True
            continue
        if skipping:
            continue
        out.append(line)
    # collapse trailing blank lines we may have left behind
    while out and out[-1].strip() == "":
        out.pop()
    return "\n".join(out) + ("\n" if out else "")


existing = codex_path.read_text() if codex_path.exists() else ""
base = strip_existing_repo_index(existing)
# Render args as a TOML array, one per line, for readability.
args_block = ",\n".join(f'  "{a}"' for a in ARGS)
separator = "\n" if base and not base.endswith("\n\n") else ""
block = (
    f"{separator}{HEADER}\n"
    f'command = "{uv}"\n'
    f"args = [\n{args_block},\n]\n"
    f'cwd = "{root}"\n'
    f"startup_timeout_sec = {timeout_sec}\n"
    f"tool_timeout_sec = {timeout_sec}\n"
    f"enabled = true\n"
    f"required = true\n"
    f'default_tools_approval_mode = "auto"\n'
)
codex_path.write_text(base + block)

print(f"wrote {zcode_path}")
print(f"wrote {codex_path}")

# --- Cline (VS Code): user-global, opt-in via --cline ------------------------
# Cline has no project-scoped MCP config; it reads a single global file. We
# resolve it the same way Cline does: $CLINE_MCP_SETTINGS_PATH, else
# $CLINE_DATA_DIR/settings/cline_mcp_settings.json, else
# ~/.cline/data/settings/cline_mcp_settings.json. Flat mcpServers shape:
# {"mcpServers": {...}} (top-level mcpServers, NOT nested under mcp).
if with_cline:
    explicit = os.environ.get("CLINE_MCP_SETTINGS_PATH", "").strip()
    if explicit:
        cline_path = Path(explicit)
    else:
        data_dir = os.environ.get("CLINE_DATA_DIR", "").strip()
        cline_root = Path(data_dir) if data_dir else Path.home() / ".cline" / "data"
        cline_path = cline_root / "settings" / "cline_mcp_settings.json"
    cline_path.parent.mkdir(parents=True, exist_ok=True)
    cline_cfg = load_json_or_empty(cline_path)
    cline_cfg.setdefault("mcpServers", {})
    cline_cfg["mcpServers"]["repo_index"] = {
        "command": uv,
        "args": ARGS,
        "env": {},
        "disabled": False,
        "autoApprove": ["repo_context", "repo_symbols", "repo_map"],
    }
    cline_path.write_text(json.dumps(cline_cfg, indent=2) + "\n")
    print(f"wrote {cline_path}  (Cline — user-global, OxAgent-scoped)")
PY

echo ""
echo "Done. Restart each client so it reloads MCP servers."
echo "Server: ${SCRIPT_PATH}"
echo "Index DB auto-refreshes before every query — no rebuild step needed."
