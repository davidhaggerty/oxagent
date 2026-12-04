#!/usr/bin/env python3
"""Find tracked files that cite a concrete file under `docs/scratch/`.

`docs/scratch/` is gitignored working material — plans, ledgers, probe
harnesses. `docs/runtime-contracts.md` states the rule plainly: scratch docs
are "never committed, never referenced as load-bearing from tracked files".
A tracked comment that says "see `docs/scratch/2026-09-23-design.md`" is
therefore a pointer to a file nobody who clones the repository can open.

Only prose counts. A path inside code (`workspace.path().join("docs/scratch/…")`)
is a test building its own fixture, not a citation, so the scan reads comment
lines and Markdown only. A path carrying a placeholder (`docs/scratch/harnesses/<name>/`)
describes the convention rather than one file, and is ignored.

Usage:
    scripts/dangling-scratch-refs.py [--max-findings N] [--verbose]
    scripts/dangling-scratch-refs.py --self-test
"""

from __future__ import annotations

import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent

REFERENCE = re.compile(
    r"docs/scratch/[A-Za-z0-9_./-]+\.(?:md|markdown|mjs|js|py|json|jsonl|sh|txt)"
)
COMMENT = re.compile(r"^\s*(///|//!|//|/\*|\*|#|--)")
MARKDOWN_SUFFIXES = {".md", ".markdown"}
SCANNED_SUFFIXES = {".md", ".markdown", ".rs", ".js", ".mjs", ".sh", ".py"}


def tracked_files() -> list[str]:
    result = subprocess.run(
        ["git", "ls-files", "-z"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=True,
    )
    return [name for name in result.stdout.split("\0") if name]


def is_prose(path: pathlib.Path, line: str) -> bool:
    return path.suffix in MARKDOWN_SUFFIXES or bool(COMMENT.match(line))


def references_in(relative: str, text: str) -> list[str]:
    path = ROOT / relative
    found: list[str] = []
    for number, line in enumerate(text.splitlines(), start=1):
        if not is_prose(path, line):
            continue
        if "<" in line or ">" in line:
            continue
        for match in REFERENCE.finditer(line):
            target = ROOT / match.group(0)
            if not target.exists():
                found.append(f"{relative}:{number} -> {match.group(0)}")
    return found


def self_test() -> int:
    checks = [
        (REFERENCE.search("see docs/scratch/2026-09-23-plan.md ok") is not None, True),
        (REFERENCE.search("docs/scratch/harnesses/<name>/") is None, True),
        (REFERENCE.search("docs/scratch/loops/") is None, True),
        (COMMENT.match("// see docs/scratch/a.md") is not None, True),
        (COMMENT.match("let a = 1;") is None, True),
    ]
    for index, (condition, expected) in enumerate(checks, start=1):
        if condition != expected:
            print(f"self-test {index} failed", file=sys.stderr)
            return 1
    print(f"dangling scratch refs self-test: {len(checks)} checks passed")
    return 0


def main() -> int:
    if "--self-test" in sys.argv:
        return self_test()

    maximum = 0
    if "--max-findings" in sys.argv:
        maximum = int(sys.argv[sys.argv.index("--max-findings") + 1])

    found: list[str] = []
    for relative in tracked_files():
        path = ROOT / relative
        if path.suffix not in SCANNED_SUFFIXES or not path.is_file():
            continue
        try:
            text = path.read_text(encoding="utf-8")
        except (UnicodeDecodeError, OSError):
            continue
        found.extend(references_in(relative, text))

    if "--verbose" in sys.argv or found:
        for row in found:
            print(row)
    print(f"dangling scratch refs: {len(found)} finding(s) (max {maximum})")
    return 0 if len(found) <= maximum else 1


if __name__ == "__main__":
    raise SystemExit(main())
