#!/usr/bin/env python3
"""Census: panic pressure in PRODUCTION code.

The house rule is "Rust: no `unwrap`/`expect` outside tests" (user-global
rule, and AGENTS.md's conventions). A broader probe tried to read the
pressure and produced a number nobody could use: it counted inline
`#[cfg(test)] mod tests` regions inside production files, so `runtime`'s "633
unwraps" was mostly its own tests (register #97).

So the question is re-asked with the region model that survives contact with
the files — the one a guard landed on:

  * a test-named file (`tests.rs`, `tests/…`) is test code in full, and
  * inside any other file, an item is test code when its own attribute block
    (the `#[…]`/`///` lines directly above the item head) carries
    `#[cfg(test)]`.

Nested items are handled by the same walk: a `#[test] fn` inside a production
file carries no `#[cfg(test)]` attribute of its own, because `#[test]` implies
it — so `#[test]` counts too, as does a `#[tokio::test]`.

Usage:
    scripts/panic_pressure.py [root] [--top N] [--min N]
    scripts/panic_pressure.py --self-test

Read the output as a ranking aid. A `.expect("…")` with a message is a
different animal from a bare `.unwrap()`, and the two are counted separately
for exactly that reason — the ranking is "where does the pressure sit", not
"which line is wrong".
"""

from __future__ import annotations

import pathlib
import re
import sys

UNWRAP = re.compile(r"\.unwrap\s*\(\s*\)")
EXPECT_MSG = re.compile(r"\.expect\s*\(\s*\"")
EXPECT_RAW = re.compile(r"\.expect\s*\(\s*r\"")
ITEM = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:default\s+)?(?:const\s+)?"
                  r"(?:async\s+)?(?:unsafe\s+)?(?:fn|impl|mod|struct|enum|trait|const|static)\b")
BLOCK_PART = ("#[", "///", "//")
TEST_MARKERS = ("#[cfg(test)]", "#[test]", "#[tokio::test]", "#[rstest]")
# The workspace's own convention for a split-out test module: `tests.rs`,
# `foo/tests.rs`, and the sibling form `feedback_tests.rs`. A file the repo
# names as tests is tests, whatever is inside it.
TEST_FILE_NAME = re.compile(r"^(?:tests|.*_tests)\.rs$")
# A module file can also be test code by DECLARATION: `#[cfg(test)] mod
# project_e2e;` in the parent says the whole file is tests, and nothing
# inside the file repeats it. Reading the file alone cannot see that — which
# is how `benchmarks/src/runner/project_e2e.rs` counted as production.
DECLARATION = re.compile(
    r"(?:^|\n)(?:[ \t]*#\[[^\]]*\][ \t]*\n)*[ \t]*(?:pub(?:\([^)]*\))?[ \t]+)?"
    r"mod[ \t]+(\w+)[ \t]*;"
)
CFG_TEST = re.compile(r"#\[cfg\(test\)\]")
# A file can also gate ITSELF from the inside: `#![cfg(test)]` after the module
# doc makes every item in the file disappear from a production build. That is
# the idiomatic form, and a reader of the file alone has to honour it — the
# `mod …;` declaration says nothing.
INNER_CFG_TEST = re.compile(r"^\s*#!\[cfg\(test\)\]", re.MULTILINE)


def is_whole_file_test(path: pathlib.Path, text: str, test_declared: set) -> bool:
    """True when every line of this file is test code, for any of the four
    reasons the workspace has: the name, the parent declaration, the inner
    `#![cfg(test)]`, or being a `tests`-named sibling."""
    stem = path.stem
    if TEST_FILE_NAME.match(path.name) or stem in test_declared:
        return True
    return bool(INNER_CFG_TEST.search(text))


def test_declared_modules(root) -> set:
    """Module stems whose `mod …;` declaration carries `#[cfg(test)]`."""
    declared = set()
    for path in pathlib.Path(root).rglob("*.rs"):
        try:
            text = path.read_text(errors="replace")
        except OSError:
            continue
        for match in DECLARATION.finditer(text):
            head = text[:match.start()]
            attributes = head.rsplit("]", 1)[-1] if "]" in head[-200:] else ""
            if CFG_TEST.search(attributes) or CFG_TEST.search(match.group(0)):
                declared.add(match.group(1))
    return declared

# (name, file body, expected (unwraps, expects_with_message, expects_total))
SELF_TEST = [
    (
        "production items count",
        [
            "fn read(path: &Path) -> Result<String> {",
            '    let text = std::fs::read_to_string(path).unwrap();',
            '    Ok(text.clone().expect("the file was just read"))',
            "}",
        ],
        (1, 1, 1),
    ),
    (
        "a #[test] fn is test code even in a production file",
        [
            "#[test]",
            "fn round_trips() {",
            "    let value = parse().unwrap();",
            '    assert_eq!(value, other().expect("built in the helper"));',
            "}",
        ],
        (0, 0, 0),
    ),
    (
        "a #[cfg(test)] helper is test code",
        [
            "#[cfg(test)]",
            "pub(crate) fn helper() -> u8 {",
            "    inner().unwrap()",
            "}",
        ],
        (0, 0, 0),
    ),
    (
        "production code AFTER a test helper still counts",
        [
            "#[cfg(test)]",
            "fn helper() -> u8 {",
            "    1",
            "}",
            "",
            "fn production() -> u8 {",
            "    other().unwrap()",
            "}",
        ],
        (1, 0, 0),
    ),
    (
        "the attribute block is read from ABOVE the head",
        [
            "/// A doc line.",
            "// A comment line.",
            "#[cfg(test)]",
            "pub(crate) fn helper() -> u8 {",
            "    inner().unwrap()",
            "}",
        ],
        (0, 0, 0),
    ),
    (
        "an item NESTED in a test module is still test code",
        [
            "#[cfg(test)]",
            "pub(crate) mod test_support {",
            "    /// A doc line whose own block names no cfg.",
            "    #[allow(clippy::await_holding_lock)]",
            "    pub(crate) async fn with_temp_dir() -> u8 {",
            "        inner().unwrap()",
            "    }",
            "}",
            "",
            "fn production() -> u8 {",
            "    other().unwrap()",
            "}",
        ],
        (1, 0, 0),
    ),
    (
        "a production module after a test module counts again",
        [
            "#[cfg(test)]",
            "mod helpers {",
            "    fn a() -> u8 {",
            "        inner().unwrap()",
            "    }",
            "}",
            "",
            "fn production() -> u8 {",
            "    outer().unwrap()",
            "}",
        ],
        (1, 0, 0),
    ),
    (
        "a SIBLING of a test item does not end the module",
        [
            "#[cfg(test)]",
            "pub(crate) mod test_support {",
            "    /// Doc line with no cfg of its own.",
            "    pub(crate) fn first() -> u8 {",
            "        inner().unwrap()",
            "    }",
            "",
            "    pub(crate) fn second() -> u8 {",
            "        other().unwrap()",
            "    }",
            "}",
            "",
            "fn production() -> u8 {",
            "    outer().unwrap()",
            "}",
        ],
        (1, 0, 0),
    ),
]

# (file name, name, file body, expected (unwraps, expects_with_message,
# expects_total)) — the file-name rule has its own cases, because a census
# that reads a *file* and a census that reads *items* need separate proofs.
SELF_TEST_FILES = [
    (
        "feedback_tests.rs",
        "a sibling test module is tests whatever is inside it",
        ["fn helper() -> u8 {", "    inner().unwrap()", "}"],
        (0, 0, 0),
    ),
    (
        "sqlite.rs",
        "production.rs is production",
        ["fn helper() -> u8 {", "    inner().unwrap()", "}"],
        (1, 0, 0),
    ),
]


def item_block(lines: list[str], index: int) -> list[str]:
    """The item's own block: its head plus the contiguous attribute, doc,
    comment and blank lines directly above it.

    Walking up from the head alone is the bug that made this census wrong the
    first time: the `#[test]` and `#[cfg(test)]` live ABOVE the `fn`, so a
    block that stops at the head sees no marker and counts the test's `unwrap`
    as production.
    """
    start = index
    while start > 0:
        candidate = lines[start - 1].strip()
        if candidate and not candidate.startswith(BLOCK_PART):
            break
        start -= 1
    return lines[start:index + 1]


def test_scoped_lines(lines: list[str]) -> list[bool]:
    """Per-line flag: is this line inside an item that is test code?

    The item's own attribute block decides (`#[test]`, `#[rstest]`,
    `#[cfg(test)]`), and containment is by indentation: everything nested
    inside a test-scoped item is test code however its own block reads, until
    a head comes back out to the test item's own level or shallower. Two
    earlier versions got this wrong — recomputing the flag per head reset it at
    the first inner fn, and tracking only the previous head's indent reset it at
    the first SIBLING — and both counted whole test modules as production (14
    false hits in `git/src/lib.rs` alone).

    `scripts/memory-census.py` grades its clone sites with this same walk, so
    "which lines are tests" has one answer in this repo.
    """
    scoped = [False] * len(lines)
    test_indent = None
    for index, line in enumerate(lines):
        if ITEM.match(line):
            block = "\n".join(item_block(lines, index))
            block_is_test = any(marker in block for marker in TEST_MARKERS)
            indent = len(line) - len(line.lstrip())
            if test_indent is not None and indent <= test_indent:
                test_indent = None
            if test_indent is None and block_is_test:
                test_indent = indent
        if test_indent is not None:
            scoped[index] = True
    return scoped


def classify_file(path: pathlib.Path, test_declared: set = frozenset()):
    """`(unwraps, expects_with_message, expects_total, hits)` for one file,
    counting production code only.

    `test_declared` is the set of module stems whose parent declaration says
    `#[cfg(test)] mod <stem>;` — a file gated at its declaration site is test
    code in full, and the file itself never says so. The other whole-file
    rule is the inner `#![cfg(test)]` (`gateway/src/http/perf.rs`).
    """
    text = path.read_text(errors="replace")
    if is_whole_file_test(path, text, test_declared):
        return 0, 0, 0, []
    lines = text.splitlines()
    unwraps = 0
    expects_with_message = 0
    expects_total = 0
    hits = []
    scoped = test_scoped_lines(lines)
    for index, line in enumerate(lines):
        if scoped[index]:
            continue
        found_unwrap = len(UNWRAP.findall(line))
        found_expect = len(EXPECT_MSG.findall(line)) + len(EXPECT_RAW.findall(line))
        bare_expects = 0
        for match in re.finditer(r"\.expect\s*\(", line):
            tail = line[match.end():].lstrip()
            if not (tail.startswith('"') or tail.startswith('r"')):
                bare_expects += 1
        if found_unwrap or found_expect or bare_expects:
            unwraps += found_unwrap
            expects_with_message += found_expect
            expects_total += found_expect + bare_expects
            hits.append((index + 1, found_unwrap, found_expect + bare_expects,
                         line.strip()[:70]))
    return unwraps, expects_with_message, expects_total, hits


def self_test() -> int:
    failures = 0
    for name, lines, expected in SELF_TEST:
        scratch = pathlib.Path("/tmp/panic_pressure_self_test.rs")
        scratch.write_text("\n".join(lines) + "\n")
        got = classify_file(scratch)[:3]
        scratch.unlink()
        if got != expected:
            failures += 1
            print(f"FAIL [{name}] expected {expected}, got {got}")
    for file_name, name, lines, expected in SELF_TEST_FILES:
        scratch = pathlib.Path("/tmp") / file_name
        scratch.write_text("\n".join(lines) + "\n")
        got = classify_file(scratch)[:3]
        scratch.unlink()
        if got != expected:
            failures += 1
            print(f"FAIL [{name}] expected {expected}, got {got}")
    # The declaration rule gets its own proof: a file whose PARENT says
    # `#[cfg(test)] mod <stem>;` never repeats that inside itself.
    declared_dir = pathlib.Path("/tmp/panic_pressure_decl")
    if declared_dir.is_dir():
        for entry in declared_dir.iterdir():
            entry.unlink()
    declared_dir.mkdir(exist_ok=True)
    (declared_dir / "runner.rs").write_text(
        "#[cfg(test)]\nmod tests;\n\n#[cfg(test)]\nmod project_e2e;\n\nmod production_child;\n"
    )
    (declared_dir / "project_e2e.rs").write_text(
        "fn harness() {\n    setup().unwrap();\n}\n"
    )
    (declared_dir / "production_child.rs").write_text(
        "fn body() {\n    other().unwrap();\n}\n"
    )
    (declared_dir / "perf.rs").write_text(
        "//! Micro-benchmarks.\n#![cfg(test)]\n\nfn bench() {\n    body().unwrap();\n}\n"
    )
    (declared_dir / "inner_gated.rs").write_text(
        "//! Gated from the inside.\n#![cfg(test)]\n\nfn bench() {\n    body().unwrap();\n}\n"
    )
    declared = test_declared_modules(declared_dir)
    expectations = [
        ("a module gated at its declaration is tests", declared_dir / "project_e2e.rs",
         declared, (0, 0, 0)),
        ("an ungated sibling still counts", declared_dir / "production_child.rs",
         declared, (1, 0, 0)),
        ("a self-gated file is tests whatever it is called", declared_dir / "perf.rs",
         declared, (0, 0, 0)),
        ("the inner gate is not name-dependent", declared_dir / "inner_gated.rs",
         declared, (0, 0, 0)),
    ]
    for name, target, declared_set, expected in expectations:
        got = classify_file(target, declared_set)[:3]
        if got != expected:
            failures += 1
            print(f"FAIL [{name}] expected {expected}, got {got}")
    for entry in declared_dir.iterdir():
        entry.unlink()
    declared_dir.rmdir()
    total_cases = len(SELF_TEST) + len(SELF_TEST_FILES) + len(expectations)
    print(f"self-test: {total_cases} cases, {failures} failures")
    return 1 if failures else 0


def main(argv) -> int:
    if "--self-test" in argv:
        return self_test()
    root = pathlib.Path("crates")
    top = 20
    args = [arg for arg in argv[1:] if not arg.startswith("--")]
    if args:
        root = pathlib.Path(args[0])
    if "--top" in argv:
        top = int(argv[argv.index("--top") + 1])
    rows = []
    test_declared = test_declared_modules(root)
    for path in sorted(root.rglob("*.rs")):
        unwraps, with_message, total, _hits = classify_file(path, test_declared)
        if unwraps or total:
            rows.append((unwraps + total, unwraps, with_message, str(path)))
    rows.sort(reverse=True)
    print(f"panic pressure in production code under {root} "
          f"({len(rows)} files): unwrap / expect-with-message / expect-bare")
    for total, unwraps, with_message, path in rows[:top]:
        bare = total - unwraps - with_message
        print(f"{total:5d}  unwrap={unwraps:4d} expect_msg={with_message:4d} "
              f"expect_bare={bare:3d}  {path}")
    print(f"TOTAL unwrap={sum(row[1] for row in rows)} "
          f"expect_with_message={sum(row[2] for row in rows)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))