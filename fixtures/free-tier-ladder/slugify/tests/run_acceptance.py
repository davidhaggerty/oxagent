"""Acceptance suite for the slugify rung.

Prints FREETIER_SLUGIFY_PASS only when every check passes; any failure
exits non-zero without printing the pass marker.
"""

import os
import sys

sys.dont_write_bytecode = True

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "src"))

from slugify import slugify  # noqa: E402

failures = []


def check(name, condition, detail=""):
    if condition:
        print(f"ok: {name}")
    else:
        failures.append(f"{name}{': ' + detail if detail else ''}")
        print(f"FAIL: {name}{': ' + detail if detail else ''}")


def main() -> int:
    check(
        "a space becomes one hyphen",
        slugify("Hello World") == "hello-world",
        repr(slugify("Hello World")),
    )
    check(
        "punctuation and spaces collapse into one hyphen",
        slugify("Hello, World!") == "hello-world",
        repr(slugify("Hello, World!")),
    )
    check(
        "leading and trailing separators are trimmed",
        slugify("  leading and trailing  ") == "leading-and-trailing",
        repr(slugify("  leading and trailing  ")),
    )
    check(
        "letters are lowercased",
        slugify("MiXeD CaSe") == "mixed-case",
        repr(slugify("MiXeD CaSe")),
    )
    check(
        "a run of hyphens is one separator",
        slugify("a--b") == "a-b",
        repr(slugify("a--b")),
    )
    check(
        "digits are kept",
        slugify("Python3") == "python3",
        repr(slugify("Python3")),
    )
    check(
        "tabs and newlines are separators",
        slugify("tabs\tand\nnewlines") == "tabs-and-newlines",
        repr(slugify("tabs\tand\nnewlines")),
    )
    check(
        "a string with no letters or digits is empty",
        slugify("!!!") == "" and slugify("") == "",
        repr(slugify("!!!")),
    )

    if failures:
        print(f"{len(failures)} check(s) failed")
        return 1
    print("FREETIER_SLUGIFY_PASS")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
