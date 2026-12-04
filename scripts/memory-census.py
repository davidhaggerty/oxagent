#!/usr/bin/env python3
"""Grade `.clone()` sites: counted is a proxy, adjudicated is the answer.

Lens 6 (memory footprint) started from a proxy — 3,090 `.clone()` call sites in
the seven hot crates — and a proxy is not a defect list. Cloning is usually the
correct shape: the value is about to be moved, the borrow checker says no, or
the source outlives the use. The loop's own history is the warning (the sleep
census counted 140 sleeps and graded most of them as the CORRECT shape), so
this census has two stages and only the second one is a ratchet:

* **counted** — the masked-source proxy, per file and production/test split.
  Lead generation only. It answers "where is the pressure", never "is this
  wrong".
* **adjudicated** — `clippy::redundant_clone` is the oracle. It fires only
  where MIR dataflow proves the clone is unnecessary: the value is never used
  again afterwards, so the copy is pure cost. Every finding is then graded:

  - ``documented_keep`` — the site carries ``// keep-clone: <reason>`` and the
    reason is printed. The annotation is a comment rather than an
    ``#[allow(clippy::redundant_clone)]`` on purpose: an allow silences the
    question, a reason answers it, and the clippy-allow ratchet in this repo is
    already polluted by suppressions nobody can read.
  - ``test_scope`` — the site is test code (a test-named file, a
    ``#[cfg(test)] mod``, a ``#[cfg(test)] mod x;`` declaration, or a
    ``#[test]`` item in a production file). Not graded: a fixture's clone is
    its own business. This is the same region rule as
    ``scripts/panic_pressure.py``, imported rather than re-derived.
  - ``ungraded`` — production, unproven, unexplained. **This is the ratchet.**

A bare ``// keep-clone:`` with no reason earns nothing and stays ``ungraded``:
an exemption nobody can read is a silence.

Usage:
    scripts/memory-census.py [PATH ...] [--json]
        Counted stage. Prints clone sites per file, production vs test scope.

    cargo clippy --workspace --all-targets --message-format=json \\
        -- -W clippy::redundant_clone > /tmp/clones.json
    scripts/memory-census.py --clippy-json /tmp/clones.json --max-ungraded N
        Adjudicated stage. Fail when ungraded findings exceed N; retire one
        (or document it) and lower N, so the class only shrinks.

    scripts/memory-census.py --self-test
        Pin the shapes that have already produced a wrong number: a clone
        inside a string literal, a clone in a comment, a bare marker, and the
        three ways a file is test code.

Exit code 1 when ungraded findings exceed the budget (or a self-test case
fails), so a pipeline step can gate on it.
"""

from __future__ import annotations

import json
import pathlib
import re
import shutil
import sys

import panic_pressure
import rust_span

CLONE_SITE = re.compile(r"\.clone\s*\(\s*\)")
KEEP = re.compile(r"//\s*keep-clone:\s*(\S.*)$")
# The lints whose firing is already an adjudication: each one names a clone
# the compiler proved unnecessary, so a finding needs only a fix or a reason.
GRADED_LINTS = frozenset({"clippy::redundant_clone"})
DEFAULT_ROOTS = ("crates", "apps")


def keep_reason(lines, index):
    """The `// keep-clone:` reason on the site or the line above it."""
    for probe in (index, index - 1):
        if 0 <= probe < len(lines):
            match = KEEP.search(lines[probe])
            if match:
                return match.group(1).strip()
    return None


def test_scope_mask(path, lines, test_declared=frozenset()):
    """Per-line flag: is this line test code?

    Whole-file rules first (the name, the parent's `#[cfg(test)] mod x;`, the
    inner `#![cfg(test)]`), then the per-item walk that keeps
    `scripts/panic_pressure.py` the single authority on which lines are tests.
    """
    if panic_pressure.is_whole_file_test(path, "\n".join(lines), test_declared):
        return [True] * len(lines)
    return panic_pressure.test_scoped_lines(lines)


def grade(lines, finding_lines, path, test_declared=frozenset()):
    """`[(line, verdict, reason)]` for one file's findings.

    A documented site outranks its scope: a reason is a human adjudication, and
    printing it is the point.
    """
    scope = test_scope_mask(path, lines, test_declared)
    graded = []
    for line in sorted(set(finding_lines)):
        index = line - 1
        reason = keep_reason(lines, index)
        if reason:
            verdict = "documented_keep"
        elif 0 <= index < len(scope) and scope[index]:
            verdict = "test_scope"
        else:
            verdict = "ungraded"
        graded.append((line, verdict, reason))
    return graded


def count_sites(roots, test_declared=frozenset()):
    """Masked-source clone sites per file, each tagged with its scope."""
    sites = []
    for root in roots:
        for path in rust_span.walk_rust_files(root):
            lines = rust_span.read_lines(path)
            masker = rust_span.Masker()
            # The mask state belongs to the file: a `\\`-continued string keeps
            # the next line's characters data, so the lines are masked in order.
            masked = [masker.mask_line(line) for line in lines]
            if not any(CLONE_SITE.search(line) for line in masked):
                continue
            scope = test_scope_mask(path, lines, test_declared)
            hits = [index for index, line in enumerate(masked) if CLONE_SITE.search(line)]
            for index in hits:
                sites.append(
                    {
                        "file": str(path),
                        "line": index + 1,
                        "scope": "test_scope" if scope[index] else "production",
                    }
                )
    return sites


def clippy_findings(messages):
    """`{file: [line, ...]}` for every adjudicating lint in a cargo JSON stream.

    Cargo emits one JSON object per line; compiler diagnostics arrive as
    `reason == "compiler-message"`, and the lint's identity is
    `message.code.code` (`clippy::redundant_clone`). The primary span is the
    site: a diagnostic carries related spans for the moves that prove it.
    """
    findings = {}
    for raw in messages:
        raw = raw.strip()
        if not raw.startswith("{"):
            continue
        try:
            entry = json.loads(raw)
        except json.JSONDecodeError:
            continue
        if entry.get("reason") != "compiler-message":
            continue
        message = entry.get("message") or {}
        code = (message.get("code") or {}).get("code")
        if code not in GRADED_LINTS:
            continue
        spans = [span for span in message.get("spans") or [] if span.get("is_primary")]
        if not spans:
            continue
        span = spans[0]
        findings.setdefault(span["file_name"], []).append(span["line_start"])
    return findings


def resolve(path_text, root):
    """A clippy span path, as a path we can read: cargo writes workspace
    members relative to the invocation directory."""
    candidate = pathlib.Path(path_text)
    return candidate if candidate.is_absolute() else root / candidate


def report_graded(findings, root, test_declared):
    rows = []
    for file_name, lines_at in sorted(findings.items()):
        path = resolve(file_name, root)
        try:
            lines = rust_span.read_lines(path)
        except OSError:
            rows.append(
                {"file": file_name, "line": line, "verdict": "ungraded", "reason": None}
                for line in sorted(set(lines_at))
            )
            continue
        for line, verdict, reason in grade(lines, lines_at, path, test_declared):
            rows.append(
                {
                    "file": str(path.relative_to(root)),
                    "line": line,
                    "verdict": verdict,
                    "reason": reason,
                }
            )
    return rows


def self_test():
    """Cases in, verdicts out — no clippy, no build. Each entry pins a shape
    that has produced a wrong number in a sibling census."""
    cases = [
        (
            "production_clone_is_ungraded",
            "churn.rs",
            "fn build(items: &[String]) -> Vec<String> {\n"
            "    let copy = items.clone();\n"
            "    copy\n"
            "}\n",
            [2],
            None,
            [("ungraded", None)],
        ),
        (
            "documented_keep_carries_its_reason",
            "churn.rs",
            "fn build(state: &State) -> Handle {\n"
            "    // keep-clone: the snapshot is moved into the spawned task.\n"
            "    let owned = state.clone();\n"
            "    owned\n"
            "}\n",
            [3],
            None,
            [("documented_keep", "the snapshot is moved into the spawned task.")],
        ),
        (
            "bare_marker_earns_nothing",
            "churn.rs",
            "fn build(state: &State) -> Handle {\n"
            "    // keep-clone:\n"
            "    let owned = state.clone();\n"
            "    owned\n"
            "}\n",
            [3],
            None,
            [("ungraded", None)],
        ),
        (
            "inline_test_module_is_test_scope",
            "churn.rs",
            "fn build() -> u8 {\n"
            "    7\n"
            "}\n"
            "\n"
            "#[cfg(test)]\n"
            "mod tests {\n"
            "    fn fixture(state: &State) -> State {\n"
            "        state.clone()\n"
            "    }\n"
            "}\n",
            [8],
            None,
            [("test_scope", None)],
        ),
        (
            "test_named_file_is_test_scope",
            "gateway_tests.rs",
            "fn fixture(state: &State) -> State {\n"
            "    state.clone()\n"
            "}\n",
            [2],
            None,
            [("test_scope", None)],
        ),
        (
            "declaration_gated_module_is_test_scope",
            "project_e2e.rs",
            "fn harness(state: &State) -> State {\n"
            "    state.clone()\n"
            "}\n",
            [2],
            frozenset({"project_e2e"}),
            [("test_scope", None)],
        ),
        (
            "test_item_in_a_production_file_is_test_scope",
            "churn.rs",
            "fn build() -> u8 {\n"
            "    7\n"
            "}\n"
            "\n"
            "#[test]\n"
            "fn build_clones_its_input() {\n"
            "    let state = State::new();\n"
            "    let copy = state.clone();\n"
            "    assert!(copy.ready());\n"
            "}\n",
            [8],
            None,
            [("test_scope", None)],
        ),
    ]
    counted = [
        (
            "a_clone_inside_a_string_is_not_a_site",
            'fn label() -> &\'static str {\n    "x.clone()"\n}\n',
            (),
            0,
        ),
        (
            "a_clone_inside_a_comment_is_not_a_site",
            "fn label() -> u8 {\n    // call x.clone() here one day\n    7\n}\n",
            (),
            0,
        ),
        (
            "a_real_clone_call_is_a_site",
            "fn build(state: &State) -> State {\n    state.clone()\n}\n",
            (),
            1,
        ),
        (
            # The reader's skip list must apply below the root, not to the
            # root's own ancestors: an absolute path inside a worktree under
            # `.worktrees/` returned zero files and read as "no findings".
            "an_absolute_root_named_like_a_skipped_dir_still_reads",
            "fn build(state: &State) -> State {\n    state.clone()\n}\n",
            (".worktrees", "deslop", "crates"),
            1,
        ),
    ]
    failures = 0
    for name, file_name, source, finding_lines, declared, expected in cases:
        path = pathlib.Path(file_name)
        lines = source.splitlines()
        got = [
            (verdict, reason)
            for _, verdict, reason in grade(lines, finding_lines, path, declared or frozenset())
        ]
        if got != expected:
            failures += 1
            print(f"FAIL {name}: expected {expected}, got {got}")
        else:
            print(f"ok   {name}: {expected[0][0]}")
    for name, source, subdirectories, expected in counted:
        scratch_root = pathlib.Path("/tmp/memory_census_self_test")
        scratch = scratch_root.joinpath(*subdirectories)
        scratch.mkdir(parents=True, exist_ok=True)
        target = scratch / "churn.rs"
        target.write_text(source)
        got = len(count_sites([scratch]))
        shutil.rmtree(scratch_root, ignore_errors=True)
        if got != expected:
            failures += 1
            print(f"FAIL {name}: expected {expected} sites, got {got}")
        else:
            print(f"ok   {name}: {expected} sites")
    total = len(cases) + len(counted)
    print(f"self-test: {total - failures}/{total}")
    return 1 if failures else 0


def report_counted(sites, as_json):
    if as_json:
        print(json.dumps(sites, indent=2))
        return
    by_file = {}
    for site in sites:
        entry = by_file.setdefault(site["file"], {"production": 0, "test_scope": 0})
        entry[site["scope"]] += 1
    print(f"clone sites (masked source, {len(sites)} total) — counted stage, "
          "lead generation only")
    print(f"{'file':64s} {'production':>10s} {'test':>6s}")
    for file_name in sorted(by_file, key=lambda name: -(by_file[name]["production"] + by_file[name]["test_scope"])):
        counts = by_file[file_name]
        print(f"{file_name:64s} {counts['production']:10d} {counts['test_scope']:6d}")
    production = sum(1 for site in sites if site["scope"] == "production")
    print(f"\ntotal: {len(sites)}  production: {production}  "
          f"test-scope: {len(sites) - production}")


def main(argv):
    roots, as_json, wants_self_test, max_ungraded, clippy_path = [], False, False, None, None
    index = 0
    while index < len(argv):
        arg = argv[index]
        if arg == "--json":
            as_json = True
        elif arg == "--self-test":
            wants_self_test = True
        elif arg == "--max-ungraded":
            index += 1
            if index >= len(argv) or not argv[index].lstrip("-").isdigit():
                return "--max-ungraded needs a count", 2
            max_ungraded = int(argv[index])
        elif arg.startswith("--max-ungraded="):
            value = arg.split("=", 1)[1]
            if not value.isdigit():
                return "--max-ungraded needs a count", 2
            max_ungraded = int(value)
        elif arg == "--clippy-json":
            index += 1
            if index >= len(argv):
                return "--clippy-json needs a file, or - for stdin", 2
            clippy_path = argv[index]
        elif arg.startswith("--clippy-json="):
            clippy_path = arg.split("=", 1)[1]
        elif arg.startswith("-"):
            return f"unknown flag {arg}", 2
        else:
            roots.append(arg)
        index += 1
    if wants_self_test:
        return "", self_test()
    root = pathlib.Path(__file__).resolve().parent.parent

    if clippy_path is None:
        wanted = roots or list(DEFAULT_ROOTS)
        test_declared = set()
        for wanted_root in wanted:
            test_declared |= panic_pressure.test_declared_modules(wanted_root)
        report_counted(count_sites(wanted, test_declared), as_json)
        return "", 0

    if clippy_path == "-":
        stream = sys.stdin.read().splitlines()
    else:
        stream = pathlib.Path(clippy_path).read_text(errors="replace").splitlines()
    findings = clippy_findings(stream)
    test_declared = set()
    for wanted_root in DEFAULT_ROOTS:
        test_declared |= panic_pressure.test_declared_modules(root / wanted_root)
    rows = report_graded(findings, root, test_declared)
    if as_json:
        print(json.dumps(rows, indent=2))
    else:
        for verdict in ("ungraded", "documented_keep", "test_scope"):
            group = [row for row in rows if row["verdict"] == verdict]
            print(f"\n=== {verdict} ({len(group)}) ===")
            for row in group:
                reason = f"   [{row['reason']}]" if row["reason"] else ""
                print(f"{row['file']}:{row['line']}{reason}")
        print(f"\ntotal findings: {len(rows)}")
        for verdict in ("ungraded", "documented_keep", "test_scope"):
            print(f"  {verdict}: {sum(1 for row in rows if row['verdict'] == verdict)}")

    ungraded = sum(1 for row in rows if row["verdict"] == "ungraded")
    if max_ungraded is not None and ungraded > max_ungraded:
        print(
            f"\nFAIL: {ungraded} ungraded clones, budget is {max_ungraded}. "
            "Retire one or document it with a `// keep-clone:` reason, "
            "then lower the budget."
        )
        return "", 1
    return "", 0


if __name__ == "__main__":
    message, code = main(sys.argv[1:])
    if message:
        print(message)
    sys.exit(code)
