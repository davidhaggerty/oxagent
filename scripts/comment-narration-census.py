#!/usr/bin/env python3
"""Find code comments that narrate history instead of stating a constraint.

`scripts/check-comments.sh` guards the diff: it refuses *new* lines that read
like a changelog. It cannot see the lines that were already there, so a
repository can carry years of "the 2026-09-20 incident did X" while every new
commit passes. This census is the other half — it walks the whole tree.

What counts as narration, and what does not:

* **dates** — unless the date is a value under test. A date inside quotes, or
  glued into an identifier (`oxagent.stale-2026-09-03`) is data, and the
  files listed in [`FIXTURE_FILES`] hold dates as fixtures.
* **"incident"** as a word — "incidental" is ordinary English and passes.
* **internal ticket ids** — `DECK-22`, `RELIABILITY-008`, `G3`, and the like
  name a tracker a reader cannot open.
* **changelog verbs** — "previously", "formerly", "was renamed", "turns out".
  "Used to <verb>" means "used for" and is not narration, so only "used to be"
  trips the pattern.

Usage:
    scripts/comment-narration-census.py [--max-findings N] [--verbose]
    scripts/comment-narration-census.py --apply-safe
    scripts/comment-narration-census.py --self-test

`--apply-safe` rewrites only the unambiguous shapes (a ticket prefix, a
parenthetical carrying a date or ticket) and refuses anything that would leave
the comment starting with punctuation or still matching the diff gate. Read
the diff after it runs; it is a first pass, not a verdict.
"""

from __future__ import annotations

import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
SOURCES = ("crates", "apps", "scripts")
SUFFIXES = (".rs", ".js", ".mjs")

COMMENT = re.compile(r"^\s*(///|//!|//|/\*|\*|--)")

DATE = re.compile(r"(?<![\w-])20\d{2}-\d{2}-\d{2}(?![\w-])")
INCIDENT = re.compile(r"\bincident\b", re.IGNORECASE)
TICKET = re.compile(
    r"\b(?:RELIABILITY|DECK|TASK|PERF|SLOP|GOL)-\d+(?:/\d+)?\b"
)
CHANGELOG_VERB = re.compile(
    r"\b(previously|formerly|once did|was renamed|renamed (?:from|to)|"
    r"historically|turns out|as discussed|per the review|used to be)\b",
    re.IGNORECASE,
)

# Where a date is the value under test, not a note about when something broke.
FIXTURE_FILES = {
    "crates/cli/src/tests.rs": "calendar arithmetic fixtures",
    "crates/runtime/src/usage_stats.rs": "usage-rollup fixture dates",
    "crates/benchmarks/src/analytics/tests.rs": "analytics fixture rows",
    "crates/memory/src/sqlite/parse.rs": "parser example timestamp",
    "crates/config/src/platform_dirs.rs": "archived-directory name example",
    "crates/llm-providers/src/openai/retry.rs": "provider error text",
}

# The diff gate, mirrored: a rewritten line must not trip it.
GATE = re.compile(
    r"previously|formerly|used to|no longer|once did|was renamed|renamed (from|to)|"
    r"as of (19|20)[0-9]{2}|since v?[0-9]+\.[0-9]+|shipped (in|with|at)|landed in|"
    r"added in|removed in|introduced in|deprecated in|fixed (in|on|by)|historically|"
    r"(before|after) the rename|(pre|post)-rename|PR #|pull #|issue #|as discussed|"
    r"per the review|turns out",
    re.IGNORECASE,
)

QUOTED = re.compile(r"'[^']*'|\"[^\"]*\"|`[^`]*`")

MARKER = re.compile(r"^(\s*(?:///|//!|//|/\*|\*|--)\s*)(.*)$")

# A ticket prefix at the start of the comment body. Only the prefix is
# removed; the indentation and marker in group 1 of MARKER are preserved.
BODY_TICKET_PREFIX = re.compile(
    r"^(?:RELIABILITY|DECK|TASK|PERF|SLOP|GOL)-\d+(?:/\d+)?(?:'s)?"
    r"(?:\s*\([^)]*\))?\s*[:\u2014\u2013-]\s*"
)
PARENTHETICAL = re.compile(
    r"\s*\([^()]*?(?:20\d{2}-\d{2}-\d{2}|incident|"
    r"(?:RELIABILITY|DECK|TASK|PERF|SLOP|GOL)-\d+)[^()]*?\)"
)


def is_data_date(line: str, match: re.Match[str]) -> bool:
    """True when a date sits in a quoted span, so it is a value, not a note."""
    for span in QUOTED.finditer(line):
        if span.start() <= match.start() < span.end():
            return True
    return False


def findings_in(path: pathlib.Path, relative: str) -> list[str]:
    categories: list[str] = []
    fixture = FIXTURE_FILES.get(relative)
    try:
        text = path.read_text(encoding="utf-8")
    except (UnicodeDecodeError, OSError):
        return categories
    for number, line in enumerate(text.splitlines(), start=1):
        if not COMMENT.match(line):
            continue
        for match in DATE.finditer(line):
            if fixture or is_data_date(line, match):
                continue
            categories.append(f"{relative}:{number} [date] {line.strip()[:110]}")
            break
        if INCIDENT.search(line):
            categories.append(f"{relative}:{number} [incident] {line.strip()[:110]}")
        if TICKET.search(line):
            categories.append(f"{relative}:{number} [ticket] {line.strip()[:110]}")
        if CHANGELOG_VERB.search(line):
            categories.append(f"{relative}:{number} [changelog] {line.strip()[:110]}")
    return categories


def walk() -> list[tuple[pathlib.Path, str]]:
    found: list[tuple[pathlib.Path, str]] = []
    for top in SOURCES:
        base = ROOT / top
        if not base.is_dir():
            continue
        for path in sorted(base.rglob("*")):
            if not path.is_file() or path.suffix not in SUFFIXES:
                continue
            if "node_modules" in path.parts or "vendor" in path.parts:
                continue
            found.append((path, str(path.relative_to(ROOT))))
    return found


BAD_BODY_START = (":", ";", ",", ".", ")", "\u2014", "-")


def rewrite(line: str) -> str:
    match = MARKER.match(line)
    if not match:
        return line
    head, body = match.group(1), match.group(2)
    original_body = body
    # Removing a leading ticket label leaves the sentence behind it, so the
    # first letter has to be capitalised or the comment reads mid-sentence.
    had_prefix = BODY_TICKET_PREFIX.match(body) is not None
    body = BODY_TICKET_PREFIX.sub("", body)
    body = PARENTHETICAL.sub("", body)
    if body == original_body:
        return line
    if had_prefix and body:
        body = body[0].upper() + body[1:]
    # Collapse space runs in the BODY only. The indentation lives in `head`
    # and must survive verbatim, or a nested comment lands at column 0.
    body = re.sub(r"\s+([:;,.])", r"\1", body)
    body = re.sub(r"[ \t]{2,}", " ", body).rstrip()
    if not body or body.startswith(BAD_BODY_START):
        return line
    rebuilt = head + body
    if GATE.search(rebuilt):
        return line
    return rebuilt


def apply_safe() -> int:
    changed = 0
    for path, relative in walk():
        # A fixture file holds dates as values; rewriting it would corrupt the
        # very example the comment exists to show.
        if relative in FIXTURE_FILES:
            continue
        try:
            text = path.read_text(encoding="utf-8")
        except (UnicodeDecodeError, OSError):
            continue
        lines = text.splitlines(keepends=True)
        touched = False
        for index, line in enumerate(lines):
            body = line.rstrip("\n")
            new = rewrite(body)
            if new != body:
                lines[index] = new + "\n" if line.endswith("\n") else new
                touched = True
                changed += 1
                print(f"rewrote {relative}:{index + 1}")
        if touched:
            path.write_text("".join(lines), encoding="utf-8")
    print(f"comment narration: {changed} line(s) rewritten")
    return 0


def self_test() -> int:
    def clean(line: str, relative: str = "crates/x/src/lib.rs") -> bool:
        categories: list[str] = []
        for match in DATE.finditer(line):
            if FIXTURE_FILES.get(relative) or is_data_date(line, match):
                continue
            categories.append("date")
        if INCIDENT.search(line):
            categories.append("incident")
        if TICKET.search(line):
            categories.append("ticket")
        if CHANGELOG_VERB.search(line):
            categories.append("changelog")
        return not categories

    checks = [
        (clean("/// A 2026-09-20 incident re-fired the summarizer."), False),
        (clean("// DECK-22: section sizes"), False),
        (clean("// incidental text passes"), True),
        (clean("// used to decide the tier"), True),
        (clean("/// `'2026-08-11 08:27:06'` is 19 bytes"), True),
        (clean("/// `oxagent.stale-2026-09-03`"), True),
        (clean("// 2026-08-03 is a Monday", "crates/cli/src/tests.rs"), True),
        (clean("// Previously the executor lived in the gateway"), False),
        (rewrite("// DECK-22: the run's sizes") == "// The run's sizes", True),
        (
            rewrite("      // RELIABILITY-020: bounded budget")
            == "      // Bounded budget",
            True,
        ),
        (
            rewrite("// interrupted (the 2026-09-20 incident class).")
            == "// interrupted.",
            True,
        ),
    ]
    for index, (condition, expected) in enumerate(checks, start=1):
        if condition != expected:
            print(f"self-test {index} failed", file=sys.stderr)
            return 1
    print(f"comment narration self-test: {len(checks)} checks passed")
    return 0


def main() -> int:
    if "--self-test" in sys.argv:
        return self_test()
    if "--apply-safe" in sys.argv:
        return apply_safe()

    maximum = 0
    if "--max-findings" in sys.argv:
        maximum = int(sys.argv[sys.argv.index("--max-findings") + 1])

    found: list[str] = []
    for path, relative in walk():
        found.extend(findings_in(path, relative))

    if "--verbose" in sys.argv or found:
        for row in found:
            print(row)
    totals = len(found)
    print(f"comment narration: {totals} finding(s) (max {maximum})")
    return 0 if totals <= maximum else 1


if __name__ == "__main__":
    raise SystemExit(main())
