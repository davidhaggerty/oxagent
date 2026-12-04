#!/usr/bin/env python3
r"""Shared Rust source reader for the census scripts in `scripts/`.

Both `long-fn-census.py` (which units are long?) and `width-weight-census.py`
(which of those lines are logic?) need the same two answers, in this order:

  1. **Where does this function end?** The closing brace rustfmt puts on its
     own line at the head's indent — not wherever a brace count lands.
  2. **Which of its characters are code?** Everything inside a string, a
     `r#"…"#` raw string, a char literal, or a comment is data, and a brace
     in data is not a block.

Answering (1) without answering (2) is what produced 77 wrong spans in the
old census, and answering (2) per line is what kept producing them: Rust's
`\` line continuation keeps a string open onto the next line, so the mask
state has to belong to the FILE, not to the line. `r"` carries zero `#`s and
is still a raw string, so the flag cannot be a hash count of zero; `'_'` is a
char literal and not a lifetime, so the two are told apart by what follows the
identifier.

This module is the only place that knows any of that. A second masker in the
repo is a second set of answers to the same question, and they will diverge —
which is how one census reported a 24-line prompt literal as the
workspace's third-longest function while the sibling census ranked the same
file's trait *declarations* as its heaviest data tables.

Usage:
    from rust_span import measure, walk_rust_files
"""

from __future__ import annotations

import os
import pathlib
import re

FN_HEAD = re.compile(
    r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:default\s+)?(?:const\s+)?(?:async\s+)?"
    r"(?:unsafe\s+)?(?:extern\s+\"[^\"]*\"\s+)?fn\s+(\w+)"
)
TEST_MODULE = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+tests?\b")
SKIP_DIRS = {"target", "node_modules", ".git", ".worktrees"}


class Masker:
    """Replace every literal and comment character with a space, keeping the
    line structure intact. The state is per-FILE on purpose — see the module
    docstring for the three ways a per-line mask gets it wrong."""

    def __init__(self) -> None:
        self.in_block_comment = False
        self.in_raw_string = False
        self.raw_hashes = 0  # '#' count on an r#"…"# opener
        self.string_continued = False  # a normal `"` string open across lines

    def mask_line(self, line: str) -> str:
        out = []
        index = 0
        length = len(line)
        while index < length:
            char = line[index]
            if self.in_block_comment:
                end = line.find("*/", index)
                if end < 0:
                    out.append(" " * (length - index))
                    return "".join(out)
                out.append(" " * (end + 2 - index))
                index = end + 2
                self.in_block_comment = False
                continue
            if self.in_raw_string:
                closing = '"' + "#" * self.raw_hashes
                end = line.find(closing, index)
                if end < 0:
                    out.append(" " * (length - index))
                    return "".join(out)
                out.append(" " * (end + len(closing) - index))
                index = end + len(closing)
                self.in_raw_string = False
                continue
            if self.string_continued:
                if char == "\\":
                    # A backslash at end of line continues the string; anything
                    # else is an escape and its next character goes with it.
                    if index + 1 >= length:
                        out.append(" ")
                        return "".join(out)
                    out.append("  ")
                    index += 2
                    continue
                out.append(" ")
                index += 1
                if char == '"':
                    self.string_continued = False
                continue
            pair = line[index:index + 2]
            if pair == "//":
                out.append(" " * (length - index))
                return "".join(out)
            if pair == "/*":
                self.in_block_comment = True
                out.append("  ")
                index += 2
                continue
            if char == "r" and line[index + 1:index + 2] in ('"', "#"):
                hashes = 0
                probe = index + 1
                while line[probe:probe + 1] == "#":
                    hashes += 1
                    probe += 1
                if line[probe:probe + 1] == '"':
                    self.in_raw_string = True
                    self.raw_hashes = hashes
                    out.append(" " * (probe + 1 - index))
                    index = probe + 1
                    continue
            if char == '"':
                self.string_continued = True
                out.append(" ")
                index += 1
                continue
            if char == "'":
                following = line[index + 1:index + 2]
                if following and (following.isalnum() or following == "_"):
                    # `'` + identifier is a LIFETIME (`'a`) or a char literal
                    # spelled as a letter or underscore (`'a'`, `'_'`). The two
                    # differ only in what follows the identifier, so scan it:
                    # treating `'_'` as a lifetime swallows the closing quote
                    # and every brace after it on that line.
                    probe = index + 1
                    while probe < length and (
                        line[probe].isalnum() or line[probe] == "_"
                    ):
                        probe += 1
                    if not (probe < length and line[probe] == "'"):
                        out.append(line[index:probe])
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
                out.append(" " * (probe - index))
                index = probe
                continue
            out.append(char)
            index += 1
        return "".join(out)


class Function:
    """One measured function: where it starts, where it ends, and its body
    with every literal and comment masked out."""

    __slots__ = ("name", "line", "span", "in_tests", "body")

    def __init__(self, name, line, span, in_tests, body):
        self.name = name
        self.line = line  # 1-based line of the `fn` head
        self.span = span
        self.in_tests = in_tests
        self.body = body  # masked source lines, head included

    @property
    def end_line(self) -> int:
        return self.line + self.span - 1

    def __repr__(self) -> str:  # pragma: no cover - diagnostics only
        return f"Function({self.name!r}, line={self.line}, span={self.span})"


class Declaration:
    """A body-less `fn` — a trait method, an `extern` prototype. It has a span
    worth recording and no body worth measuring."""

    __slots__ = ("name", "line", "span")

    def __init__(self, name, line, span):
        self.name = name
        self.line = line
        self.span = span

    def __repr__(self) -> str:  # pragma: no cover - diagnostics only
        return f"Declaration({self.name!r}, line={self.line}, span={self.span})"


def measure(lines, is_test_file: bool = False, with_tests: bool = False):
    """Return `(functions, declarations)` for one file's source lines.

    A `fn` head ends at the first line that ends with `{` (a body) or `;` (a
    declaration) — rustfmt wraps signatures, so the head is not always the
    first line. A body ends at the line where the running brace depth, taken
    from the head's own depth, returns to it.
    """
    masker = Masker()
    masked = [masker.mask_line(line) for line in lines]
    deltas = [line.count("{") - line.count("}") for line in masked]
    functions = []
    declarations = []
    in_tests = is_test_file
    depth = 0
    index = 0
    while index < len(masked):
        if TEST_MODULE.match(masked[index]):
            in_tests = True
        head = FN_HEAD.match(masked[index])
        if head and (with_tests or not in_tests):
            cursor = index
            while cursor < len(masked):
                stripped = masked[cursor].rstrip()
                if stripped.endswith(("{", ";", "}")):
                    break
                cursor += 1
            if cursor >= len(masked):
                declarations.append(Declaration(head.group(1), index + 1, 1))
                depth += deltas[index]
                index += 1
                continue
            closed = masked[cursor].rstrip().endswith("}")
            if closed and cursor == index:
                # A one-line body: `fn f() -> u8 { 7 }`.
                functions.append(
                    Function(head.group(1), index + 1, 1, in_tests, masked[index:index + 1])
                )
                depth += deltas[index]
                index += 1
                continue
            has_body = masked[cursor].rstrip().endswith("{")
            running = 0
            end = len(masked) - 1
            for scan in range(index, len(masked)):
                running += deltas[scan]
                if scan < cursor:
                    continue
                if has_body and running <= 0:
                    end = scan
                    break
                if not has_body:
                    end = scan
                    break
            span = end - index + 1
            record = Function(head.group(1), index + 1, span, in_tests, masked[index:end + 1])
            if has_body:
                functions.append(record)
            else:
                declarations.append(Declaration(head.group(1), index + 1, span))
        depth += deltas[index]
        index += 1
    return functions, declarations


def walk_rust_files(root):
    """Every `.rs` file under `root`, skipping build and VCS directories.

    The skip list applies BELOW the root, never to the root's own ancestors: a
    session working in `.worktrees/<name>` passes an absolute root whose parts
    include `.worktrees`, and a parts-based test skipped every file in the tree
    — a silent zero, which reads as "no findings" rather than an error. The
    walk is pruned at each level instead, so `target/` is never descended into.
    """
    root_path = pathlib.Path(root)
    for directory, subdirectories, filenames in os.walk(root_path):
        subdirectories[:] = sorted(name for name in subdirectories if name not in SKIP_DIRS)
        for name in sorted(filenames):
            if name.endswith(".rs"):
                yield pathlib.Path(directory) / name


def read_lines(path) -> list:
    return pathlib.Path(path).read_text(errors="replace").splitlines()


def census(root, with_tests: bool = False):
    """`(functions, declarations)` for a whole tree, each entry carrying its
    path."""
    functions = []
    declarations = []
    for path in walk_rust_files(root):
        lines = read_lines(path)
        file_functions, file_declarations = measure(
            lines, path.name.startswith("tests"), with_tests
        )
        for function in file_functions:
            functions.append((str(path), function))
        for declaration in file_declarations:
            declarations.append((str(path), declaration))
    return functions, declarations