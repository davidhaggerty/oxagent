"""Acceptance suite for the exact-money rung.

Prints FREETIER_LEDGER_PASS only when every check passes; any failure
exits non-zero without printing the pass marker.
"""

import os
import sys

sys.dont_write_bytecode = True

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "src"))

from ledger import allocate, parse_amount, sum_amounts  # noqa: E402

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


def check_raises(name, fn):
    """Run one check that must raise ValueError."""
    try:
        got = fn()
    except ValueError:
        print(f"ok: {name}")
        return
    except Exception as exc:
        failures.append(name)
        print(f"FAIL: {name}: raised {type(exc).__name__} instead of ValueError: {exc}")
        return
    failures.append(name)
    print(f"FAIL: {name}: expected ValueError, got {got!r}")


def main() -> int:
    # 1. The plain shapes.
    check("an integer amount gets two decimals", lambda: parse_amount("12"), "12.00")
    check("one decimal digit is padded", lambda: parse_amount("12.5"), "12.50")
    check("whitespace is ignored", lambda: parse_amount("  12.34  "), "12.34")
    check("a plus sign is allowed", lambda: parse_amount("+7.10"), "7.10")
    check("a minus sign is kept", lambda: parse_amount("-3.5"), "-3.50")

    # 2. The rounding: a tie goes to the even digit.
    check("a tie rounds to even (2.675)", lambda: parse_amount("2.675"), "2.68")
    check("a tie rounds to even (2.685)", lambda: parse_amount("2.685"), "2.68")
    check("a tie rounds to even (0.125)", lambda: parse_amount("0.125"), "0.12")
    check("a tie rounds to even (1.005)", lambda: parse_amount("1.005"), "1.00")
    check("a tie rounds to even (8.165)", lambda: parse_amount("8.165"), "8.16")
    check("a tiny tie rounds to zero", lambda: parse_amount("0.005"), "0.00")

    # 3. The zero has one spelling.
    check("a negative zero is a zero", lambda: parse_amount("-0.004"), "0.00")
    check("a negative tie is a zero", lambda: parse_amount("-0.005"), "0.00")

    # 4. What is not an amount.
    for bad in [
        "",
        "   ",
        "abc",
        "1.2.3",
        "--5",
        "+-1",
        "1,234",
        ".5",
        "5.",
        "1e5",
        "0x10",
        "1 2",
    ]:
        check_raises(f"{bad!r} is not an amount", lambda bad=bad: parse_amount(bad))

    # 5. The sum.
    check("an empty list sums to zero", lambda: sum_amounts([]), "0.00")
    check("two amounts add up", lambda: sum_amounts(["1.10", "2.20"]), "3.30")
    check("tenths add up exactly", lambda: sum_amounts(["0.1", "0.2"]), "0.30")
    check("a sum rounds half to even", lambda: sum_amounts(["2.675"]), "2.68")
    check("opposite amounts cancel", lambda: sum_amounts(["-1.50", "1.50"]), "0.00")
    check("a hundred cents make a dollar", lambda: sum_amounts(["0.01"] * 100), "1.00")
    check_raises("a string is not a list", lambda: sum_amounts("1.00"))
    check_raises("a bad entry is rejected", lambda: sum_amounts(["1.00", "oops"]))

    # 6. The split: the parts must add up to the total exactly.
    check(
        "a third each leaves a cent for the first",
        lambda: allocate("10.00", ["1", "1", "1"]),
        ["3.34", "3.33", "3.33"],
    )
    check(
        "a tiny total leaves a cent off the first",
        lambda: allocate("0.05", ["1", "1", "1"]),
        ["0.01", "0.02", "0.02"],
    )
    check(
        "a quarter and three quarters split cleanly",
        lambda: allocate("10.00", ["1", "3"]),
        ["2.50", "7.50"],
    )
    check(
        "two thirds rounds to two decimals",
        lambda: allocate("1.00", ["2", "1"]),
        ["0.67", "0.33"],
    )
    check(
        "a negative total is split the same way",
        lambda: allocate("-10.00", ["1", "1", "1"]),
        ["-3.34", "-3.33", "-3.33"],
    )
    check(
        "a hundred splits into thirds",
        lambda: allocate("100.00", ["1", "1", "1"]),
        ["33.34", "33.33", "33.33"],
    )
    check(
        "a zero total gives zero parts",
        lambda: allocate("0.00", ["1", "1"]),
        ["0.00", "0.00"],
    )
    check(
        "no weights give no parts",
        lambda: allocate("10.00", []),
        [],
    )
    check(
        "a zero weight takes nothing",
        lambda: allocate("10.00", ["1", "0"]),
        ["10.00", "0.00"],
    )
    check(
        "weights that sum to zero give zero parts",
        lambda: allocate("10.00", ["0", "0"]),
        ["0.00", "0.00"],
    )
    check(
        "three quarters and a quarter split cleanly",
        lambda: allocate("10.00", ["3", "1"]),
        ["7.50", "2.50"],
    )
    check(
        "two and a half splits with a cent over",
        lambda: allocate("2.50", ["1", "1", "1"]),
        ["0.84", "0.83", "0.83"],
    )
    check(
        "a total that divides exactly needs no correction",
        lambda: allocate("7.77", ["1", "1", "1"]),
        ["2.59", "2.59", "2.59"],
    )
    check(
        "the correction goes to the largest weight",
        lambda: allocate("10.00", ["1", "3", "3"]),
        ["1.43", "4.28", "4.29"],
    )
    check_raises("a negative weight is rejected", lambda: allocate("10.00", ["-1"]))
    check_raises("a bad weight is rejected", lambda: allocate("10.00", ["y"]))
    check_raises("a bad total is rejected", lambda: allocate("x", ["1"]))

    if failures:
        print(f"{len(failures)} check(s) failed")
        return 1
    print("FREETIER_LEDGER_PASS")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
