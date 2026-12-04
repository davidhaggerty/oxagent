"""Acceptance suite for the settlement rung — this file IS the contract.

Every check below states one rule of `settle` and pins its result. A
solution that satisfies every check satisfies the contract. The suite prints
FREETIER_CONTRACT_PASS only when every check passes; any failure exits
non-zero without printing the pass marker.
"""

import os
import sys

sys.dont_write_bytecode = True

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "src"))

from settlement import settle  # noqa: E402

failures = []


def check(name, fn, expected):
    """Run one check; a raised exception is a failure, not a crash."""
    try:
        got = fn()
    except Exception as exc:  # the stub raises; so does a broken solution
        failures.append(name)
        print(f"FAIL: {name}: raised {type(exc).__name__}: {exc}")
        return
    if got == expected:
        print(f"ok: {name}")
    else:
        failures.append(name)
        print(f"FAIL: {name}: expected {expected!r}, got {got!r}")


def main() -> int:
    # One line, one total.
    check("a line settles to one total", lambda: settle(["USD 12.50"]), ["USD 12.50"])
    check(
        "a negative total keeps its sign",
        lambda: settle(["EUR -3.50"]),
        ["EUR -3.50"],
    )
    check(
        "the totals come back sorted by code",
        lambda: settle(["USD 10.00", "EUR 5.00"]),
        ["EUR 5.00", "USD 10.00"],
    )

    # A code is three uppercase letters.
    check("a lowercase code is not a code", lambda: settle(["usd 2.00"]), [])
    check("a four-letter code is not a code", lambda: settle(["EURO 2.00"]), [])
    check("a two-letter code is not a code", lambda: settle(["GB 2.00"]), [])
    check(
        "a line with a bad code is skipped",
        lambda: settle(["USD 1.00", "usd 2.00", "EURO 3.00", "GB 4.00"]),
        ["USD 1.00"],
    )

    # Comments, blank lines and short lines.
    check(
        "a comment is stripped",
        lambda: settle(["USD 1.00 # the first invoice"]),
        ["USD 1.00"],
    )
    check("a line that is only a comment is skipped", lambda: settle(["# USD 1.00"]), [])
    check("a blank line is skipped", lambda: settle(["", "   "]), [])
    check("a line without an amount is skipped", lambda: settle(["USD"]), [])
    check(
        "a line whose comment leaves no amount is skipped",
        lambda: settle(["USD # note"]),
        [],
    )

    # An amount is a signed decimal number.
    check(
        "a line whose amount is not a number is skipped",
        lambda: settle(["USD abc"]),
        [],
    )
    check("a line with two dots is skipped", lambda: settle(["USD 1.2.3"]), [])
    check("a line whose fraction has no digits is skipped", lambda: settle(["USD .5"]), [])
    check("a line whose amount has no fraction digits is skipped", lambda: settle(["USD 5."]), [])
    check("a leading plus is a sign", lambda: settle(["USD +3.00"]), ["USD 3.00"])

    # Totals.
    check(
        "the same code sums",
        lambda: settle(["USD 1.00", "USD 2.00"]),
        ["USD 3.00"],
    )
    check(
        "a total of zero is not a total",
        lambda: settle(["USD 1.00", "USD -1.00"]),
        [],
    )
    check(
        "the sum is rounded once, at the end",
        lambda: settle(["USD +0.015", "USD -0.010"]),
        [],
    )
    check(
        "the sum is rounded once, at the end (two halves)",
        lambda: settle(["USD 1.005", "USD 1.005"]),
        ["USD 2.01"],
    )
    check(
        "a total that rounds to zero is not a total",
        lambda: settle(["USD 0.005"]),
        [],
    )
    check(
        "a zero amount is not a total",
        lambda: settle(["USD 1.00", "EUR 0.00"]),
        ["USD 1.00"],
    )

    # The rounding of a total.
    check("a tie rounds to even (2.675)", lambda: settle(["USD 2.675"]), ["USD 2.68"])
    check("a tie rounds to even (1.005)", lambda: settle(["USD 1.005"]), ["USD 1.00"])
    check("a tie rounds to even (0.125)", lambda: settle(["USD 0.125"]), ["USD 0.12"])
    check("a tie rounds to even (2.685)", lambda: settle(["USD 2.685"]), ["USD 2.68"])

    # The shape of a line.
    check("a tab separates the code from the amount", lambda: settle(["USD\t1.00"]), ["USD 1.00"])
    check(
        "surrounding whitespace is ignored",
        lambda: settle(["  USD 1.00  "]),
        ["USD 1.00"],
    )
    check(
        "an extra token after the amount is ignored",
        lambda: settle(["USD 1.00 extra"]),
        ["USD 1.00"],
    )
    check(
        "three codes come back in order",
        lambda: settle(["USD 1.00", "EUR 2.00", "GBP 3.00"]),
        ["EUR 2.00", "GBP 3.00", "USD 1.00"],
    )
    check("no lines settle to nothing", lambda: settle([]), [])

    if failures:
        print(f"{len(failures)} check(s) failed")
        return 1
    print("FREETIER_CONTRACT_PASS")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
