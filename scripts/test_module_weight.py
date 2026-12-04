#!/usr/bin/env python3
"""How much of a source file is its own `#[cfg(test)] mod tests`?

Line count is not weight, and neither is line count minus the obvious: a
file's size can be almost entirely its own test module, which changes what
the number means. This separates production lines from an inline test module
per file, so a ranking of the largest files says *what* each one is big in.

    file                                   total   test  share
    crates/swarm/src/tools.rs               2192   1322    60%

Only `#[cfg(test)]` **immediately followed by `mod tests`** counts. A
`#[cfg(test)]` attribute on a single item near the top of a file is not a test
module, and treating it as one reported `cli/main.rs` (2,903 of 2,927) and
`llm-providers/src/openai.rs` (2,347 of 2,372) as 99% test files. Files whose
tests already live in a sibling `tests.rs` are skipped: their inline test
lines are single-digit.

Usage:
    scripts/test_module_weight.py [root] [--top N]
    scripts/test_module_weight.py --self-test

Read the output as a ranking aid: a high share says where a file's length
lives, not that the tests are in the wrong place. Splitting one out is a
mechanical move whose diff should be reviewable at a glance.
"""

from __future__ import annotations

import pathlib
import re
import sys

import rust_span

# `#[cfg(test)]` immediately followed by `mod tests`, tolerating a trailing
# line comment on the attribute (rustfmt keeps it, and a stricter pattern
# under-reports the file it claims to measure). Matching the opener is half the
# job: the module's END comes from `rust_span`, the repo's one Rust reader, so
# a brace inside a string cannot stretch the count.
TEST_MODULE = re.compile(
    r"^[ \t]*#\[cfg\(test\)\][ \t]*(?://[^\n]*)?\n[ \t]*mod[ \t]+tests\b",
    re.MULTILINE,
)
MIN_SIZE = 200

# (name, file body, expected inline-test line count) — hand-built shapes, one
# per way this census has been wrong.
SELF_TEST = [
    (
        "a trailing inline test module counts",
        [
            "pub fn brief() -> u8 {",
            "    1",
            "}",
            "",
            "#[cfg(test)]",
            "mod tests {",
            "    use super::*;",
            "    #[test]",
            "    fn t() {}",
            "}",
        ],
        6,
    ),
    (
        "a #[cfg(test)] item is not a module",
        [
            "#[cfg(test)]",
            "fn helper() -> u8 {",
            "    1",
            "}",
            "",
            "pub fn brief() -> u8 {",
            "    helper_or(2)",
            "}",
        ],
        0,
    ),
    (
        "a trailing comment on the attribute is still the module",
        [
            "pub fn brief() -> u8 {",
            "    1",
            "}",
            "#[cfg(test)] // see the timeout note",
            "mod tests {",
            "    #[test]",
            "    fn t() {}",
            "}",
        ],
        5,
    ),
    (
        "code after the module is not the module",
        [
            "#[cfg(test)]",
            "mod tests {",
            "    #[test]",
            "    fn t() {}",
            "}",
            "",
            "pub fn after() -> u8 {",
            "    2",
            "}",
        ],
        5,
    ),
    (
        "a brace inside a string does not end the module",
        [
            "#[cfg(test)]",
            "mod tests {",
            "    #[test]",
            '    fn t() { assert_eq!("{", "{"); }',
            "}",
        ],
        5,
    ),
]


def inline_test_lines(text: str) -> int:
    """Lines the file's own `#[cfg(test)] mod tests` occupies, header included,
    or 0 when it has none."""
    marker = TEST_MODULE.search(text)
    if not marker:
        return 0
    masker = rust_span.Masker()
    masked = [masker.mask_line(line) for line in text.splitlines()]
    start = text[:marker.start()].count("\n")
    depth = 0
    opened = False
    for index in range(start, len(masked)):
        depth += masked[index].count("{") - masked[index].count("}")
        if depth > 0:
            opened = True
        elif opened:
            return index - start + 1
    return len(masked) - start if opened else 0


def self_test() -> int:
    failures = 0
    for name, lines, expected in SELF_TEST:
        got = inline_test_lines("\n".join(lines) + "\n")
        if got != expected:
            failures += 1
            print(f"FAIL [{name}] expected {expected} inline test lines, got {got}")
    print(f"self-test: {len(SELF_TEST)} cases, {failures} failures")
    return 1 if failures else 0


def census(root: pathlib.Path, min_size: int):
    rows = []
    for path in sorted(root.rglob("*.rs")):
        if path.name == "tests.rs" or "tests" in path.parts:
            continue
        text = path.read_text(errors="replace")
        total = len(text.splitlines())
        if total < min_size:
            continue
        rows.append((total, inline_test_lines(text), str(path)))
    rows.sort(reverse=True)
    return rows


def main(argv) -> int:
    if "--self-test" in argv:
        return self_test()
    root = pathlib.Path("crates")
    top = 12
    args = [arg for arg in argv[1:] if not arg.startswith("--")]
    if args:
        root = pathlib.Path(args[0])
    if "--top" in argv:
        top = int(argv[argv.index("--top") + 1])
    rows = census(root, MIN_SIZE)
    print(f"files over {MIN_SIZE} lines under {root}: {len(rows)}")
    print(f"{'file':46} {'total':>6} {'test':>6} {'share':>6}")
    for total, inline, path in rows[:top]:
        share = f"{100 * inline / total:.0f}%" if inline else "-"
        print(f"{path:46} {total:6d} {inline:6d} {share:>6}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))