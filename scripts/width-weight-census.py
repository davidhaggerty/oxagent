#!/usr/bin/env python3
"""Split the long functions in a crate into *weight* and *data*.

Line count is not complexity. A twelve-row data table and a gate ladder
can both be 700 lines, and only one of them is worth decomposing — so
this ranks by **control flow per line** instead, which is the cheapest
signal that separates them:

    ratio = (if | for | while | match | loop | let) / lines

Function bodies are read through `rust_span.py`, the same masker the
long-function census uses, so the two rankings cannot disagree about where
a function ends or which of its characters are code — a body that is mostly
a prompt or a fixture manifest scores near zero and lands in the DATA
bucket, whatever its length.

Usage:
    scripts/width-weight-census.py [root] [--min-lines N] [--all]
    scripts/width-weight-census.py --self-test

Read the output as a ranking aid, not a verdict: a high ratio means the
function *behaves*; it does not mean the function is badly written. The
question this answers is only ever "is there logic here to name?".
"""

from __future__ import annotations

import re
import sys

import rust_span

FLOW = re.compile(r"(?<![\w.])(?:if|for|while|match|loop|let)\s")
CUT = 0.03

# Verdict + span cases, on sources that cannot drift.
#
# This list used to ALSO carry six real tree functions (`harness_abilities`,
# `build_rest_router`, …) with an expected verdict. That is a change detector:
# The split of `harness_abilities_benchmark` from a data table into
# assembly code moved it across the cut, and the self-test has been red since —
# for a change that was correct. A verdict on a live tree is the census's
# OUTPUT, not its contract; what must not drift is the reader's arithmetic, and
# a synthetic source is the only form of that which cannot drift.
SPAN_FIXTURES = [
    (
        "a body that is mostly a literal",
        [
            "fn system_prompt() -> &'static str {",
            '    "Step one: read the task.",',
            '    "Step two: run the tests.",',
            '    "Step three: report the result.",',
            "}",
        ],
        "system_prompt",
        5,
        "data",
    ),
    (
        "a body that is mostly logic",
        [
            "fn ladder(steps: &[u8]) -> usize {",
            "    let mut total = 0;",
            "    for step in steps {",
            "        if *step > 0 {",
            "            total += 1;",
            "        }",
            "    }",
            "    total",
            "}",
        ],
        "ladder",
        9,
        "weight",
    ),
    (
        "a body-less declaration",
        [
            "pub trait ConsultBroker {",
            "    async fn consult(",
            "        &self,",
            "        session: Session,",
            "    ) -> Result<ConsultResult>;",
            "}",
        ],
        "consult",
        4,
        "declaration",
    ),
    (
        # The shape that split created and this self-test then broke on: a body
        # that is calls and assignments, no branches. It is the boundary case
        # between "a table" and "logic", pinned as source rather than as a
        # function somewhere in the tree.
        "a body that is calls and assignments",
        [
            "fn assemble(pool: &Pool) -> Ready {",
            "    let a = pool.fetch();",
            "    let b = pool.derive(&a);",
            "    let c = pool.join(b);",
            "    Ready { a, b, c }",
            "}",
        ],
        "assemble",
        6,
        "weight",
    ),
]


def flow_count(body) -> int:
    return len(FLOW.findall("\n".join(body)))


def verdict(ratio: float, cut: float = CUT) -> str:
    return "data" if ratio < cut else "weight"


def classify(functions):
    rows = []
    for path, function in functions:
        flow = flow_count(function.body)
        ratio = flow / function.span if function.span else 0.0
        rows.append((ratio, flow, function.span, path, function.name, function.line))
    rows.sort()
    return rows


def census(root: str):
    functions, declarations = rust_span.census(root)
    return classify(functions), declarations


def measure(lines, name):
    """`(flow, span, kind)` for one named function, or None when it is absent.

    `kind` is "function" or "declaration": a body-less `fn` has no body to
    weigh, and telling the two apart is what stops a declaration from
    masquerading as a zero-flow function.
    """
    functions, declarations = rust_span.measure(lines)
    for function in functions:
        if function.name == name:
            return flow_count(function.body), function.span, "function"
    for declaration in declarations:
        if declaration.name == name:
            return 0, declaration.span, "declaration"
    return None


def self_test(argv) -> int:
    failures = 0
    for case, source, name, want_span, want in SPAN_FIXTURES:
        got = measure(source, name)
        if got is None:
            failures += 1
            print(f"FAIL [{case}] {name}: not found")
            continue
        flow, span, kind = got
        have = "declaration" if kind == "declaration" else verdict(flow / span)
        ok = have == want and span == want_span
        failures += 0 if ok else 1
        print(
            f"{'PASS ' if ok else 'FAIL '} [{case}] {name} — "
            f"{flow}/{span} = {flow / span:.3f} -> {have} "
            f"(want {want}, {want_span} lines)"
        )
    print(f"self-test: {len(SPAN_FIXTURES) - failures}/{len(SPAN_FIXTURES)}")
    return 1 if failures else 0


def main(argv) -> int:
    if "--self-test" in argv:
        return self_test(argv)
    root = "crates"
    min_lines = 80
    args = [a for a in argv[1:] if not a.startswith("--")]
    if args:
        root = args[0]
    if "--min-lines" in argv:
        min_lines = int(argv[argv.index("--min-lines") + 1])
    show_all = "--all" in argv

    rows, declarations = census(root)
    rows = [row for row in rows if row[2] >= min_lines]
    data = [row for row in rows if verdict(row[0]) == "data"]
    print(f"functions over {min_lines} lines under {root}: {len(rows)}")
    print(f"  data-leaning : {len(data)}")
    print(f"  weight-bearing: {len(rows) - len(data)}")
    print(f"  body-less declarations skipped: {len(declarations)}\n")
    limit = len(rows) if show_all else 12
    print("=== DATA-LEANING (candidates for a shape note, not a refactor) ===")
    for ratio, flow, span, path, name, line in data[:limit]:
        print(f"  {ratio:.3f}  {flow:>3}/{span:>4}  {path}:{line} {name}")
    print("\n=== WEIGHT-BEARING (candidates for a named phase) ===")
    for ratio, flow, span, path, name, line in rows[-limit:][::-1]:
        print(f"  {ratio:.3f}  {flow:>3}/{span:>4}  {path}:{line} {name}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))