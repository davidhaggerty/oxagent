#!/usr/bin/env bash
# Keep safety rules early and instructions small enough to leave budget for
# user/ancestor tiers. Runtime limits preserve structure; this prefix check is
# an authoring policy, not a simulation of the configurable loader.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
python3 "$ROOT/scripts/check-agents-md.py" "$ROOT"
