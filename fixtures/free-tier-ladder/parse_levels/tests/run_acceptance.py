"""Acceptance suite for the parse_levels rung.

Prints FREETIER_PARSELOG_PASS only when every check passes; any failure
exits non-zero without printing the pass marker.
"""

import os
import sys

sys.dont_write_bytecode = True

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "src"))

from parse_levels import summarize  # noqa: E402

failures = []


def check(name, condition, detail=""):
    if condition:
        print(f"ok: {name}")
    else:
        failures.append(f"{name}{': ' + detail if detail else ''}")
        print(f"FAIL: {name}{': ' + detail if detail else ''}")


def main() -> int:
    summary = summarize(
        [
            "INFO started",
            "WARN slow response",
            "ERROR boom",
            "INFO done",
        ]
    )
    check("the levels are counted", summary["info"] == 2, repr(summary))
    check("warn is counted", summary["warn"] == 1, repr(summary))
    check("error is counted", summary["error"] == 1, repr(summary))
    check(
        "the longest message wins",
        summary["longest"] == "slow response",
        repr(summary),
    )
    check(
        "the first error's line is numbered",
        summary["first_error"] == 3,
        repr(summary),
    )

    ignored = summarize(
        [
            "# a comment",
            "",
            "DEBUG not a level we know",
            "ERROR first",
            "ERROR second",
        ]
    )
    check(
        "ignored lines are not messages",
        ignored["info"] == 0 and ignored["warn"] == 0 and ignored["error"] == 2,
        repr(ignored),
    )
    check(
        "ignored lines still count towards the line number",
        ignored["first_error"] == 4,
        repr(ignored),
    )
    check(
        "the longest of the messages wins",
        ignored["longest"] == "second",
        repr(ignored),
    )

    empty = summarize([])
    check(
        "no lines means no message",
        empty["longest"] == "" and empty["first_error"] == 0,
        repr(empty),
    )
    check(
        "no lines means no counts",
        empty["info"] == 0 and empty["warn"] == 0 and empty["error"] == 0,
        repr(empty),
    )

    tie = summarize(["INFO aaaa", "INFO bbbb"])
    check(
        "a tie on the longest message keeps the first",
        tie["longest"] == "aaaa",
        repr(tie),
    )

    if failures:
        print(f"{len(failures)} check(s) failed")
        return 1
    print("FREETIER_PARSELOG_PASS")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
