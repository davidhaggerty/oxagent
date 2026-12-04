"""Acceptance suite for the top_k rung.

Prints FREETIER_TOPK_PASS only when every check passes; any failure exits
non-zero without printing the pass marker.
"""

import os
import sys

sys.dont_write_bytecode = True

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "src"))

from topk import top_k  # noqa: E402

failures = []


def check(name, condition, detail=""):
    if condition:
        print(f"ok: {name}")
    else:
        failures.append(f"{name}{': ' + detail if detail else ''}")
        print(f"FAIL: {name}{': ' + detail if detail else ''}")


def main() -> int:
    check(
        "the highest count comes first",
        top_k({"a": 3, "b": 5, "c": 1}, 2) == [("b", 5), ("a", 3)],
        repr(top_k({"a": 3, "b": 5, "c": 1}, 2)),
    )
    check(
        "a tie is broken alphabetically",
        top_k({"b": 2, "a": 2, "c": 1}, 2) == [("a", 2), ("b", 2)],
        repr(top_k({"b": 2, "a": 2, "c": 1}, 2)),
    )
    check(
        "fewer entries than k returns them all",
        top_k({"a": 1}, 3) == [("a", 1)],
        repr(top_k({"a": 1}, 3)),
    )
    check(
        "k of zero returns nothing",
        top_k({"a": 1}, 0) == [],
        repr(top_k({"a": 1}, 0)),
    )
    check(
        "a negative k returns nothing",
        top_k({"a": 1}, -2) == [],
        repr(top_k({"a": 1}, -2)),
    )
    check(
        "an empty map returns nothing",
        top_k({}, 3) == [],
        repr(top_k({}, 3)),
    )
    check(
        "the input order does not matter",
        top_k({"z": 1, "y": 1, "x": 1}, 3) == [("x", 1), ("y", 1), ("z", 1)],
        repr(top_k({"z": 1, "y": 1, "x": 1}, 3)),
    )
    check(
        "only the requested count is returned",
        len(top_k({"a": 1, "b": 2, "c": 3, "d": 4}, 3)) == 3,
        repr(top_k({"a": 1, "b": 2, "c": 3, "d": 4}, 3)),
    )

    if failures:
        print(f"{len(failures)} check(s) failed")
        return 1
    print("FREETIER_TOPK_PASS")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
