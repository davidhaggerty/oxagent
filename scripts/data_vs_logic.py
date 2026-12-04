#!/usr/bin/env python3
"""Where does prompt/data TEXT live inside production source?

The smell is a *block of text* carried inside a logic file — a system prompt,
a template, a canned response — because it makes the file's size describe
something other than what it does, and it hides the logic among the prose.
`wc -l` cannot see it, and a function census counts the enclosing function as
one unit.

So this measures exactly one thing: the longest **multi-line string literal**
per production file. Deliberately narrow, because the broader readings both
lie:

  * "any string character on this line" counted 48 lines of
    `include_str!` fixture registrations in `benchmarks/src/lib.rs` as one
    text block — a registry is a table, and the text lives in the fixture;
  * "60% of the line is literal" counted the same 47 registrations as text,
    because a long fixture path *is* most of its line.

A block of text is one literal that spans lines. Comments are excluded:
prose in `//` is documentation, prose inside a literal is data the compiler
carries. Literal state is per-FILE, for the reason `scripts/rust_span.py`
documents — Rust's `\` line continuation keeps a string open across lines.

Usage:
    scripts/data_vs_logic.py [root] [--top N] [--min-lines N]
    scripts/data_vs_logic.py --self-test

Read the output as a ranking aid: a long run is a candidate to move into a
prompt-asset or fixture module, not an instruction to do it.
"""

from __future__ import annotations

import pathlib
import re
import sys

CODE, COMMENT, STRING, RAW = "code", "comment", "string", "raw"
PATH_MACRO = re.compile(r"include_(?:str|bytes)!\s*$")

# (name, file body, expected spans as (start_line, span)) — hand-built shapes,
# one per way this census has been wrong.
SELF_TEST = [
    (
        "a line-continued string counts",
        [
            "fn system_prompt() -> &'static str {",
            '    "Decide whether the run satisfies EVERY requirement. \\',
            "    A reject must name which requirement is unsatisfied.\"",
            "}",
        ],
        [(2, 2)],
    ),
    (
        "comments are documentation, not data",
        [
            "/// A doc comment spanning",
            "/// more than one line.",
            "fn brief() -> u8 {",
            "    // and a block comment",
            "    // that also spans lines",
            "    1",
            "}",
        ],
        [],
    ),
    (
        "a multi-line raw string counts",
        [
            "const SERVER: &str = r#\"",
            "import json, sys",
            "TOOLS = [",
            "    {\"name\": \"ping\"},",
            "]",
            "\"#;",
        ],
        [(1, 6)],
    ),
    (
        "a fixture registry is a table, not a text block",
        [
            "fn scaffold() -> Vec<(&'static str, &'static str)> {",
            "    vec![",
            '        ("README.md", include_str!("../fixtures/README.md")),',
            '        ("grade.py", include_str!("../fixtures/grade.py")),',
            "    ]",
            "}",
        ],
        [],
    ),
    (
        "one-line literals do not count",
        [
            "fn name() -> &'static str {",
            '    "a single line of text"',
            "}",
        ],
        [],
    ),
    (
        "a char literal brace does not open a block",
        [
            "fn braces() -> bool {",
            "    let ch = '{';",
            "    ch == '}'",
            "}",
        ],
        [],
    ),
]


def classify(line, state):
    """Classify every character of one line, advancing `state` across lines."""
    kinds = [CODE] * (len(line) + 1)
    index = 0
    length = len(line)
    while index < length:
        char = line[index]
        if state["block"]:
            end = line.find("*/", index)
            if end < 0:
                for slot in range(index, length):
                    kinds[slot] = COMMENT
                return kinds, state
            for slot in range(index, end + 2):
                kinds[slot] = COMMENT
            index = end + 2
            state["block"] = False
            continue
        if state["raw"] is not None:
            closing = '"' + "#" * state["raw"]
            end = line.find(closing, index)
            if end < 0:
                for slot in range(index, length):
                    kinds[slot] = RAW
                return kinds, state
            for slot in range(index, end + len(closing)):
                kinds[slot] = RAW
            index = end + len(closing)
            state["raw"] = None
            continue
        if state["string"]:
            if char == "\\":
                kinds[index] = STRING
                if index + 1 < length:
                    kinds[index + 1] = STRING
                    index += 2
                else:
                    index += 1
                continue
            kinds[index] = STRING
            index += 1
            if char == '"':
                state["string"] = False
            continue
        pair = line[index:index + 2]
        if pair == "//":
            for slot in range(index, length):
                kinds[slot] = COMMENT
            return kinds, state
        if pair == "/*":
            state["block"] = True
            kinds[index] = kinds[index + 1] = COMMENT
            index += 2
            continue
        if char == "r" and line[index + 1:index + 2] in ('"', "#"):
            hashes = 0
            probe = index + 1
            while line[probe:probe + 1] == "#":
                hashes += 1
                probe += 1
            if line[probe:probe + 1] == '"':
                state["raw"] = hashes
                for slot in range(index, probe + 1):
                    kinds[slot] = RAW
                index = probe + 1
                continue
        if char == '"':
            state["string"] = True
            # An `include_str!` path is a tracked-file manifest, not data
            # mixed into logic: the text lives in the fixture.
            kinds[index] = CODE if PATH_MACRO.search(line[:index]) else STRING
            index += 1
            continue
        if char == "'":
            following = line[index + 1:index + 2]
            if following and (following.isalnum() or following == "_"):
                probe = index + 1
                while probe < length and (line[probe].isalnum() or line[probe] == "_"):
                    probe += 1
                if not (probe < length and line[probe] == "'"):
                    index = probe
                    continue
            probe = index + 1
            while probe < length:
                if line[probe] == "\\":
                    probe += 2
                    continue
                if line[probe] == "'":
                    probe += 1
                    break
                probe += 1
            for slot in range(index, min(probe, length)):
                kinds[slot] = STRING
            index = probe
            continue
        index += 1
    return kinds, state


def multi_line_spans(text):
    """(start_line, span) for every literal that spans more than one line."""
    state = {"block": False, "string": False, "raw": None}
    lines = text.splitlines()
    spans = []
    opened_at = 0
    for number, line in enumerate(lines, 1):
        open_before = state["string"] or state["raw"] is not None
        kinds, state = classify(line, state)
        still_open = state["string"] or state["raw"] is not None
        if open_before and not still_open and opened_at and number > opened_at:
            spans.append((opened_at, number - opened_at + 1))
            opened_at = 0
        if not open_before and still_open:
            opened_at = number
    return spans


def census(root: pathlib.Path, min_lines: int):
    rows = []
    for path in sorted(root.rglob("*.rs")):
        if path.name == "tests.rs" or "tests" in path.parts:
            continue
        text = path.read_text(errors="replace")
        for start, span in multi_line_spans(text):
            if span >= min_lines:
                rows.append((span, str(path), start))
    rows.sort(reverse=True)
    return rows


def self_test() -> int:
    failures = 0
    for name, lines, expected in SELF_TEST:
        got = multi_line_spans("\n".join(lines) + "\n")
        if got != expected:
            failures += 1
            print(f"FAIL [{name}] expected {expected}, got {got}")
    print(f"self-test: {len(SELF_TEST)} cases, {failures} failures")
    return 1 if failures else 0


def main(argv) -> int:
    if "--self-test" in argv:
        return self_test()
    root = pathlib.Path("crates")
    top = 15
    min_lines = 10
    args = [arg for arg in argv[1:] if not arg.startswith("--")]
    if args:
        root = pathlib.Path(args[0])
    if "--top" in argv:
        top = int(argv[argv.index("--top") + 1])
    if "--min-lines" in argv:
        min_lines = int(argv[argv.index("--min-lines") + 1])
    rows = census(root, min_lines)
    print(f"multi-line literals over {min_lines} lines under {root}: {len(rows)}")
    print(f"{'lines':>6}  file:start")
    for span, path, start in rows[:top]:
        print(f"{span:6d}  {path}:{start}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))