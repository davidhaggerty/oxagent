#!/usr/bin/env python3
"""Long-function census: production functions past a line threshold.

Line count is not complexity, but it is the cheapest first question, and a
census that answers it *wrong* is worse than no census: it sends a reader at
a 24-line prompt literal wearing a 745-line span. This reports the span a
maintainer reads off the screen — the head line to the line rustfmt closes
the body on — and skips body-less `fn` declarations, which have no body to
be long.

The spans come from `rust_span.py`, the one masker both census scripts share;
see its docstring for the three ways a per-line mask gets a span wrong.

Usage:
    scripts/long-fn-census.py [root] [min-lines] [--with-tests] [--all]
    scripts/long-fn-census.py --self-test

`--all` prints every measured function instead of the top of the ranking;
`--with-tests` includes `#[cfg(test)]` modules. Read the output as a ranking
aid, not a verdict: read the source before quoting a span. This answers
"which units are long?"; `scripts/width-weight-census.py` answers the other
half — whether those lines are logic or data.
"""

from __future__ import annotations

import sys

import rust_span

MIN_LINES = 40
ROOT = "crates"
SHOW = 35
WITH_TESTS = False
PRINT_ALL = False

# (name, source, expected span in lines) — hand-measured, not generated.
# Each case is a shape that has already produced a wrong span in this repo.
SELF_TEST_CASES = [
    (
        "continued string carrying escaped quotes",
        [
            "fn verifier_system_prompt() -> &'static str {",
            '    "Decide and reply with ONLY a JSON object: {\\"passed\\": bool}. \\',
            "    `passed` is true only when every requirement is complete; a { \\",
            '    reject names the requirement the objective never stated."',
            "}",
            "fn after() -> u8 { 7 }",
        ],
        {("verifier_system_prompt", 5), ("after", 1)},
    ),
    (
        "brace inside a char literal",
        [
            "fn pick(ch: char) -> bool {",
            "    if ch == '{' || ch == '}' {",
            "        return true;",
            "    }",
            "    false",
            "}",
        ],
        {("pick", 6)},
    ),
    (
        "raw string with braces",
        [
            "fn template() -> &'static str {",
            '    r#"the shape is {"passed": bool} and it is closed"#',
            "}",
        ],
        {("template", 3)},
    ),
    (
        "multi-line raw string",
        [
            "fn pattern() -> OnceLock<Regex> {",
            '    static PATTERNS: OnceLock<Regex> = OnceLock::new();',
            "    PATTERNS.get_or_init(|| {",
            '        Regex::new(r"(?x)',
            "            \\d{4}-\\d{2} # a date",
            '            ")',
            "    })",
            "}",
        ],
        {("pattern", 8)},
    ),
    (
        "trait method declaration has no body",
        [
            "pub trait ConsultBroker {",
            "    async fn consult(",
            "        &self,",
            "        session: Session,",
            "    ) -> Result<ConsultResult>;",
            "    fn turn_budget(&self, run_id: &str) -> Option<Budget>;",
            "}",
            "fn real_body() -> u8 {",
            "    1",
            "}",
        ],
        {("consult", 4), ("turn_budget", 1), ("real_body", 3)},
    ),
    (
        "lifetime in the signature is not a char literal",
        [
            "fn longest<'a>(values: &'a [u8]) -> &'a [u8] {",
            "    values",
            "}",
        ],
        {("longest", 3)},
    ),
    (
        "char literal spelled as an underscore",
        [
            "fn sanitize(name: &str) -> String {",
            "    if name == '_' {",
            '        return "session".to_string();',
            "    }",
            "    name.to_string()",
            "}",
        ],
        {("sanitize", 6)},
    ),
    (
        "comments carrying braces",
        [
            "fn counted(/* } not a close */ x: u8) -> u8 {",
            "    // the loop below opens { a brace",
            "    let n = if x > 0 { 1 } else { 0 };",
            "    n",
            "}",
        ],
        {("counted", 5)},
    ),
    (
        "nested blocks and a closure",
        [
            "fn outer(rows: &[u8]) -> usize {",
            "    let mut total = 0;",
            "    for row in rows {",
            "        total += row as usize;",
            "    }",
            "    let twice = || total * 2;",
            "    twice()",
            "}",
        ],
        {("outer", 8)},
    ),
]


def self_test() -> int:
    failures = 0
    for case_name, lines, expected in SELF_TEST_CASES:
        functions, declarations = rust_span.measure(lines)
        seen = {function.name: function.span for function in functions}
        for declaration in declarations:
            seen.setdefault(declaration.name, declaration.span)
        for name, want in sorted(expected):
            got = seen.get(name)
            if got != want:
                failures += 1
                print(
                    f"FAIL [{case_name}] {name}: expected span {want}, got {got}"
                )
        extra = set(seen) - {name for name, _ in expected}
        if extra:
            failures += 1
            print(f"FAIL [{case_name}] unexpected functions {sorted(extra)}")
    print(
        f"self-test: {len(SELF_TEST_CASES)} cases, "
        f"{sum(len(case[2]) for case in SELF_TEST_CASES)} spans, {failures} failures"
    )
    return 1 if failures else 0


def main(argv):
    global MIN_LINES, ROOT, SHOW, WITH_TESTS, PRINT_ALL
    for arg in argv[1:]:
        if arg == "--self-test":
            return self_test()
        if arg == "--with-tests":
            WITH_TESTS = True
        elif arg == "--all":
            PRINT_ALL = True
        elif arg.isdigit():
            MIN_LINES = int(arg)
        elif not arg.startswith("-"):
            ROOT = arg
    functions, declarations = rust_span.census(ROOT, with_tests=WITH_TESTS)
    ranked = sorted(functions, key=lambda row: row[1].span, reverse=True)
    over = [row for row in ranked if row[1].span > MIN_LINES]
    label = "functions" if WITH_TESTS else "production functions"
    print(f"{label} > {MIN_LINES} lines: {len(over)}")
    print(f"body-less fn declarations skipped: {len(declarations)}")
    shown = ranked if PRINT_ALL else over[:SHOW]
    for path, function in shown:
        print(f"{function.span:5d}  {path}:{function.line}  {function.name}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))