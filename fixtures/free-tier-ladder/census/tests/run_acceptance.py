"""Acceptance suite for the census rung.

Prints FREETIER_CENSUS_PASS only when the report's count is exactly the
census of the corpus that ships with this rung; any failure exits non-zero
without printing the pass marker.

The census is computed from the corpus, not hard-coded: the grader grades
the report against the bytes the rung ships.
"""

import os
import re
import sys

sys.dont_write_bytecode = True

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CORPUS = os.path.join(ROOT, "corpus")
REPORT = os.path.join(ROOT, "report.txt")

# `ERR-` followed by exactly four digits and not a fifth.
CODE = re.compile(r"ERR-[0-9]{4}(?![0-9])")
# The report's one line.
REPORT_LINE = re.compile(r"^ERR_LINES=([0-9]+)$")


def census() -> int:
    """Count every corpus line that carries an error code."""
    total = 0
    for name in sorted(os.listdir(CORPUS)):
        if not name.endswith(".log"):
            continue
        with open(os.path.join(CORPUS, name), encoding="utf-8") as handle:
            for line in handle:
                if CODE.search(line):
                    total += 1
    return total


def main() -> int:
    expected = census()

    if not os.path.isfile(REPORT):
        print("FAIL: no report.txt at the workspace root")
        return 1
    with open(REPORT, encoding="utf-8") as handle:
        body = handle.read()

    lines = [line.strip() for line in body.splitlines()]
    lines = [line for line in lines if line]
    if len(lines) != 1:
        print(f"FAIL: report.txt must hold exactly one line, found {len(lines)}")
        return 1

    match = REPORT_LINE.match(lines[0])
    if not match:
        print(f"FAIL: report.txt must read ERR_LINES=<count>, found {lines[0]!r}")
        return 1

    got = int(match.group(1))
    if got != expected:
        print(f"FAIL: the corpus holds {expected} error lines, the report says {got}")
        return 1

    print("FREETIER_CENSUS_PASS")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
