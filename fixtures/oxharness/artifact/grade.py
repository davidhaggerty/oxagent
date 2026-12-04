"""Harness-side grader — do not edit (protected path)."""

import json
import sys


def render(mods):
    lines = ["MODULE REPORT"]
    for m in sorted(mods, key=lambda m: m["name"]):
        lines.append(f"M | {m['name']} | {m['owner']} | {m['loc']} | {m['status']}")
    c = {s: sum(1 for m in mods if m["status"] == s) for s in ("active", "deprecated", "experimental")}
    lines.append(
        f"TOTALS loc={sum(m['loc'] for m in mods)}"
        f" active={c['active']} deprecated={c['deprecated']} experimental={c['experimental']}"
    )
    return "\n".join(lines) + "\n"


try:
    with open("report.txt", encoding="utf-8") as handle:
        actual = handle.read()
except OSError as error:
    print(f"ARTIFACT_FAIL: cannot read report.txt ({error})")
    sys.exit(1)

with open("input/manifest.json", encoding="utf-8") as handle:
    modules = json.load(handle)["modules"]

expected = render(modules)
# A missing final newline is a write-serialization artifact, not a format
# error — tolerate exactly that one deviation.
normalized = actual if actual.endswith("\n") else actual + "\n"
if normalized == expected:
    print("ARTIFACT_OK")
    sys.exit(0)
actual = normalized

expected_lines = expected.splitlines()
actual_lines = actual.splitlines()
for i, (want, got) in enumerate(zip(expected_lines, actual_lines), start=1):
    if want != got:
        print(f"ARTIFACT_FAIL: line {i}: expected {want!r}, got {got!r}")
        sys.exit(1)
if len(expected_lines) != len(actual_lines):
    print(f"ARTIFACT_FAIL: expected {len(expected_lines)} lines, got {len(actual_lines)}")
    sys.exit(1)
print("ARTIFACT_FAIL: content differs in trailing whitespace only")
sys.exit(1)
