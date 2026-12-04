#!/usr/bin/env python3
"""Find functions that no code calls — with the two traps that make a naive
reference count lie.

`rustc`'s `dead_code` lint cannot see a `pub` function used from another crate,
so a public helper nobody calls survives a clean build. The shipped
reachability census reads reference counts that include doc comments and test
code, so a function mentioned once in a `///` link reads as referenced. This
scan asks a narrower question and answers it exactly:

* **masked counting** — comments and string literals are masked before the
  name is counted, so only code references count. A name that appears in a
  doc link or a log string is reported as `mentions`, not as a caller.
* **test scope is not a caller** — a `#[test]` function is invoked by the
  harness, never by name; `panic_pressure.test_scoped_lines` (the shared
  region rule) and the test-file rules exclude them.
* **trait impls are not dead** — a method inside `impl Trait for Type` is
  called through the trait, and its name never appears at a call site. The
  first run of this scan reported two `serde::de::Visitor` methods as dead
  before the filter went in; that is the trap the self-test pins.

Usage:
    scripts/dead-code-census.py [--min-span N] [--json] [--max-dead N]
    scripts/dead-code-census.py --self-test

A finding is a lead, never a verdict: trace it (string-built identifiers,
macro dispatch, Tauri command tables, `#[no_mangle]`, trait objects) before
deleting. `--max-dead` is the ratchet — retire one, lower the budget.
"""

from __future__ import annotations

import json
import pathlib
import re
import sys

import panic_pressure
import rust_span

ROOTS = ("crates", "apps")
IDENT = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
IMPL = re.compile(r"^\s*impl\b")
# `#[serde(default = "default_limit")]` names its helper inside the attribute's
# string. The masker blanks strings, so without this every serde default
# reads as unreferenced — twelve of them at `--min-span 3` on the first run.
ATTRIBUTE = re.compile(r"#\[")
DEFAULT_MIN_SPAN = 8


def count_lines(lines, code, mentions):
    """Fold one file's lines into the `code` and `mentions` counts."""
    masker = rust_span.Masker()
    for line in lines:
        masked = masker.mask_line(line)
        for token in IDENT.findall(masked):
            code[token] = code.get(token, 0) + 1
        # An attribute is code even when the name it carries is a string: the
        # derive/serde/clap machinery resolves it by name at compile time.
        # Counting every identifier on the line can only rescue an item, never
        # manufacture a finding.
        if ATTRIBUTE.search(masked):
            for token in IDENT.findall(line):
                code[token] = code.get(token, 0) + 1
        for token in IDENT.findall(line):
            mentions[token] = mentions.get(token, 0) + 1


def identifier_counts(roots):
    """`(code, mentions)`: masked occurrences, and raw occurrences."""
    code, mentions = {}, {}
    for root in roots:
        for path in rust_span.walk_rust_files(root):
            try:
                lines = rust_span.read_lines(path)
            except OSError:
                continue
            count_lines(lines, code, mentions)
    return code, mentions


def enclosing_trait_impl(masked_lines, head_index):
    """True when the nearest `impl` above `head_index` is `impl Trait for T`."""
    for index in range(head_index, -1, -1):
        if IMPL.match(masked_lines[index]):
            return " for " in masked_lines[index]
    return False


def classify(path, lines, declared, code, mentions, min_span):
    """`[{name, line, span, mentions}]` for this file's dead functions."""
    masked = []
    masker = rust_span.Masker()
    for line in lines:
        masked.append(masker.mask_line(line))
    if panic_pressure.is_whole_file_test(path, "\n".join(lines), declared):
        return []
    scoped = panic_pressure.test_scoped_lines(lines)
    dead = []
    for function in rust_span.measure(lines, path.name.startswith("tests"), True)[0]:
        if function.span < min_span:
            continue
        head = function.line - 1
        if function.in_tests or (0 <= head < len(scoped) and scoped[head]):
            continue
        if enclosing_trait_impl(masked, head):
            continue
        # One masked occurrence is the definition line itself.
        if code.get(function.name, 0) > 1:
            continue
        dead.append(
            {
                "name": function.name,
                "file": str(path),
                "line": function.line,
                "span": function.span,
                "mentions": max(mentions.get(function.name, 0) - 1, 0),
            }
        )
    return dead


def scan(roots, min_span):
    code, mentions = identifier_counts(roots)
    declared = set()
    for root in roots:
        declared |= panic_pressure.test_declared_modules(root)
    findings = []
    for root in roots:
        for path in rust_span.walk_rust_files(root):
            try:
                lines = rust_span.read_lines(path)
            except OSError:
                continue
            findings.extend(classify(path, lines, declared, code, mentions, min_span))
    findings.sort(key=lambda row: row["span"], reverse=True)
    return findings


SELF_TEST = [
    (
        "a_function_nobody_calls_is_dead",
        "churn.rs",
        "fn orphan(state: &State) -> u8 {\n"
        "    state.ready as u8\n"
        "}\n",
        {"orphan": 1},
        {"orphan": 1},
        1,
    ),
    (
        "a_called_function_is_not_dead",
        "churn.rs",
        "fn helper(state: &State) -> u8 {\n"
        "    state.ready as u8\n"
        "}\n"
        "fn caller(state: &State) -> u8 {\n"
        "    helper(state)\n"
        "}\n",
        {"helper": 2, "caller": 1},
        {"helper": 2, "caller": 1},
        1,
    ),
    (
        "a_doc_mention_is_not_a_caller",
        "churn.rs",
        "/// See [`orphan`] for the headless twin.\n"
        "fn orphan(state: &State) -> u8 {\n"
        "    state.ready as u8\n"
        "}\n",
        {"orphan": 1},
        {"orphan": 2},
        1,
    ),
    (
        "a_string_mention_is_not_a_caller",
        "churn.rs",
        "fn orphan(state: &State) -> u8 {\n"
        "    let label = \"orphan\";\n"
        "    state.ready as u8 + label.len() as u8\n"
        "}\n",
        {"orphan": 1},
        {"orphan": 2},
        1,
    ),
    (
        "a_test_module_item_is_not_reported",
        "churn.rs",
        "fn live() -> u8 {\n"
        "    7\n"
        "}\n"
        "\n"
        "#[cfg(test)]\n"
        "mod tests {\n"
        "    fn fixture() -> u8 {\n"
        "        live()\n"
        "    }\n"
        "}\n",
        {"fixture": 1, "live": 2},
        {"fixture": 1, "live": 2},
        0,
    ),
    (
        "a_test_item_in_a_production_file_is_not_reported",
        "churn.rs",
        "fn live() -> u8 {\n"
        "    7\n"
        "}\n"
        "\n"
        "#[test]\n"
        "fn checks_the_live_path() {\n"
        "    assert_eq!(live(), 7);\n"
        "}\n",
        {"checks_the_live_path": 1, "live": 2},
        {"checks_the_live_path": 1, "live": 2},
        0,
    ),
    (
        "a_trait_impl_method_is_not_dead",
        "churn.rs",
        "struct Vtor;\n"
        "impl<'de> serde::de::Visitor<'de> for Vtor {\n"
        "    fn visit_str(&self, value: &str) -> u8 {\n"
        "        value.len() as u8\n"
        "    }\n"
        "}\n",
        {"visit_str": 1},
        {"visit_str": 1},
        0,
    ),
    (
        "an_inherent_method_nobody_calls_is_dead",
        "churn.rs",
        "struct Pool;\n"
        "impl Pool {\n"
        "    fn orphan(&self) -> u8 {\n"
        "        7\n"
        "    }\n"
        "}\n",
        {"orphan": 1},
        {"orphan": 1},
        1,
    ),
    (
        "a_short_function_is_below_the_bar",
        "churn.rs",
        "fn tiny() -> u8 {\n"
        "    7\n"
        "}\n",
        {"tiny": 1},
        {"tiny": 1},
        0,
    ),
]


# Per-case span bar: the tiny case is 3 lines and must fall BELOW its bar.
CASE_MIN_SPAN = {"a_short_function_is_below_the_bar": 4}

# Counting cases: they exercise `count_lines`, not `classify`, because the
# question is which occurrences of a name count as a reference at all.
COUNT_SELF_TEST = [
    (
        "an_attribute_named_helper_counts_as_a_reference",
        '#[serde(default = "default_limit")]\n'
        "fn default_limit() -> u32 {\n"
        "    20\n"
        "}\n",
        "default_limit",
        2,
    ),
    (
        "a_string_named_helper_outside_an_attribute_does_not",
        "fn log_name() -> &'static str {\n"
        '    "default_limit"\n'
        "}\n",
        "default_limit",
        0,
    ),
]


def self_test():
    failures = 0
    scratch_dir = pathlib.Path("/tmp/dead_code_census_self_test")
    scratch_dir.mkdir(exist_ok=True)
    for name, file_name, source, code, mentions, expected in SELF_TEST:
        path = scratch_dir / file_name
        path.write_text(source)
        found = classify(path, source.splitlines(), set(), code, mentions, CASE_MIN_SPAN.get(name, 3))
        path.unlink()
        if len(found) != expected:
            failures += 1
            print(f"FAIL {name}: expected {expected} finding(s), got {len(found)}: {found}")
        else:
            print(f"ok   {name}: {expected} finding(s)")
    scratch_dir.rmdir()
    for name, source, symbol, expected in COUNT_SELF_TEST:
        code, mentions = {}, {}
        count_lines(source.splitlines(), code, mentions)
        got = code.get(symbol, 0)
        if got != expected:
            failures += 1
            print(f"FAIL {name}: expected {expected} code reference(s), got {got}")
        else:
            print(f"ok   {name}: {expected} code reference(s)")
    total = len(SELF_TEST) + len(COUNT_SELF_TEST)
    print(f"self-test: {total - failures}/{total}")
    return 1 if failures else 0


def main(argv):
    roots, as_json, wants_self_test, max_dead = [], False, False, None
    min_span = DEFAULT_MIN_SPAN
    index = 0
    while index < len(argv):
        argument = argv[index]
        if argument == "--json":
            as_json = True
        elif argument == "--self-test":
            wants_self_test = True
        elif argument == "--min-span":
            index += 1
            if index >= len(argv) or not argv[index].isdigit():
                return "--min-span needs a line count", 2
            min_span = int(argv[index])
        elif argument == "--max-dead":
            index += 1
            if index >= len(argv) or not argv[index].isdigit():
                return "--max-dead needs a count", 2
            max_dead = int(argv[index])
        elif argument.startswith("--max-dead="):
            value = argument.split("=", 1)[1]
            if not value.isdigit():
                return "--max-dead needs a count", 2
            max_dead = int(value)
        elif argument.startswith("-"):
            return f"unknown flag {argument}", 2
        else:
            roots.append(argument)
        index += 1
    if wants_self_test:
        return "", self_test()
    findings = scan(roots or list(ROOTS), min_span)

    if as_json:
        print(json.dumps(findings, indent=2))
    else:
        total = sum(row["span"] for row in findings)
        print(
            f"{len(findings)} functions over {min_span} lines with no code reference "
            f"({total} lines) — leads, each one hand-traced before deletion"
        )
        print(f"{'span':>5s} {'mentions':>8s}  definition")
        for row in findings:
            print(f"{row['span']:5d} {row['mentions']:8d}  {row['name']}  {row['file']}:{row['line']}")

    if max_dead is not None and len(findings) > max_dead:
        print(
            f"\nFAIL: {len(findings)} unreferenced functions, budget is {max_dead}. "
            "Retire one, then lower the budget."
        )
        return "", 1
    return "", 0


if __name__ == "__main__":
    message, code = main(sys.argv[1:])
    if message:
        print(message)
    sys.exit(code)
