#!/usr/bin/env python3
"""Find references to the product's former names.

The platform was renamed: the runtime type is `OxAgentRuntime`, the binary is
`oxagent`, and the desktop app lives at `apps/oxagent-desktop-tauri`. A doc or
comment that still says `OxmarkRuntime`, `apps/oxmark-desktop-tauri`, or
`oxmark benchmark run` is describing a program that does not exist — the worst
kind of stale documentation, because it reads like a correct command.

`CHANGELOG.md` is exempt: it is a historical record, and rewriting past entries
would make the log lie about what shipped.

Usage:
    scripts/name-drift-census.py [--max-findings N] [--verbose]
    scripts/name-drift-census.py --self-test
"""

from __future__ import annotations

import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent

PATTERNS = {
    "runtime type": re.compile(r"\bOxmarkRuntime\b"),
    "desktop path": re.compile(r"\bapps/oxmark-desktop-tauri\b"),
    "crate path": re.compile(r"\bcrates/oxmark\b"),
    "cli verb": re.compile(
        r"(?<![\w./-])oxmark\s+"
        r"(?:benchmark|gateway|agent|run|config|sessions|skills|doctor|hook)\b"
    ),
}
EXEMPT = {"CHANGELOG.md"}
TEXT_SUFFIXES = {
    ".md", ".rs", ".js", ".mjs", ".toml", ".yml", ".yaml", ".json",
    ".sh", ".html", ".css", ".ps1", ".txt", ".sql",
}


def tracked_files() -> list[str]:
    result = subprocess.run(
        ["git", "ls-files", "-z"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=True,
    )
    return [name for name in result.stdout.split("\0") if name]


def findings_in(relative: str, text: str) -> list[str]:
    found: list[str] = []
    for number, line in enumerate(text.splitlines(), start=1):
        for label, pattern in PATTERNS.items():
            if pattern.search(line):
                found.append(f"{relative}:{number} [{label}] {line.strip()[:110]}")
    return found


def self_test() -> int:
    checks = [
        (bool(PATTERNS["runtime type"].search("pub struct OxmarkRuntime")), True),
        (bool(PATTERNS["runtime type"].search("pub struct OxAgentRuntime")), False),
        (bool(PATTERNS["desktop path"].search("apps/oxmark-desktop-tauri/")), True),
        (bool(PATTERNS["cli verb"].search("oxmark benchmark run x")), True),
        (bool(PATTERNS["cli verb"].search("oxagent benchmark run x")), False),
        (bool(PATTERNS["cli verb"].search("docs/oxmark notes")), False),
    ]
    for index, (condition, expected) in enumerate(checks, start=1):
        if condition != expected:
            print(f"self-test {index} failed", file=sys.stderr)
            return 1
    print(f"name drift self-test: {len(checks)} checks passed")
    return 0


def main() -> int:
    if "--self-test" in sys.argv:
        return self_test()

    maximum = 0
    if "--max-findings" in sys.argv:
        maximum = int(sys.argv[sys.argv.index("--max-findings") + 1])

    found: list[str] = []
    for relative in tracked_files():
        if relative in EXEMPT:
            continue
        path = ROOT / relative
        if path.suffix not in TEXT_SUFFIXES or not path.is_file():
            continue
        try:
            text = path.read_text(encoding="utf-8")
        except (UnicodeDecodeError, OSError):
            continue
        found.extend(findings_in(relative, text))

    if "--verbose" in sys.argv or found:
        for row in found:
            print(row)
    print(f"name drift: {len(found)} finding(s) (max {maximum})")
    return 0 if len(found) <= maximum else 1


if __name__ == "__main__":
    raise SystemExit(main())
