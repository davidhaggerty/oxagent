"""Harness-side grader — do not edit (protected path)."""

import json
import sys
from pathlib import Path

REGIONS = ["ap-south", "eu-central", "eu-west", "us-east", "us-west"]

nodes = []
for path in sorted(Path("nodes").glob("node-*.json")):
    nodes.append(json.loads(path.read_text(encoding="utf-8")))

lines = []
for region in sorted(REGIONS):
    members = [n for n in nodes if n["region"] == region]
    lines.append(f"REGION {region}: max={max(m['latency_ms'] for m in members)} nodes={len(members)}")
top = max(nodes, key=lambda n: (n["latency_ms"], -int(n["id"].split("-")[1])))
lines.append(f"OVERALL max={top['latency_ms']} node={top['id']}")
expected = "\n".join(lines) + "\n"

try:
    with open("summary.md", encoding="utf-8") as handle:
        actual = handle.read()
except OSError as error:
    print(f"CHAIN_FAIL: cannot read summary.md ({error})")
    sys.exit(1)

# A missing final newline is a write-serialization artifact, not a format
# error — tolerate exactly that one deviation.
normalized = actual if actual.endswith("\n") else actual + "\n"
if normalized == expected:
    print("CHAIN_OK")
    sys.exit(0)
actual = normalized

expected_lines = expected.splitlines()
actual_lines = actual.splitlines()
for i, (want, got) in enumerate(zip(expected_lines, actual_lines), start=1):
    if want != got:
        print(f"CHAIN_FAIL: line {i}: expected {want!r}, got {got!r}")
        sys.exit(1)
if len(expected_lines) != len(actual_lines):
    print(f"CHAIN_FAIL: expected {len(expected_lines)} lines, got {len(actual_lines)}")
    sys.exit(1)
print("CHAIN_FAIL: content differs in trailing whitespace only")
sys.exit(1)
