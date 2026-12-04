#!/usr/bin/env python3
"""Adjudicate sleeps in Rust source: synchronizer, poll backoff, TTL fixture.

A sleep in a test is three different things and only one is a defect:

* ``synchronizer`` — a sleep standing in for a signal: sleep, then assert. The
  test measures the scheduler and fails on a loaded machine. (DS-29's class.)
* ``poll_backoff`` — a sleep *inside* a retry loop that re-checks a condition.
  Correct: the loop, not the sleep, decides when to stop.
* ``ttl_fixture`` — a sleep that lets something expire (a TTL, a timeout, a
  retention window), where the wall clock is the subject of the assertion.

Counting them is not a census; adjudicating is. This tool does the adjudication
from three signals:

* **scope** — inside a ``#[cfg(test)]`` module or a test-named file, or in
  production. A production sleep is the owning code's business, so it is
  reported but never graded.
* **loop** — the sleep sits inside a ``loop`` / ``for`` / ``while`` block still
  open at the sleep (brace-matched from the enclosing ``fn``).
* **assert** — an ``assert*!``/``panic!`` follows before the enclosing block
  closes; and the test's own name, when it names an expiry (``ttl``, ``age``,
  ``expire``, ``timeout``, ``stale``, ``retention``), makes the clock the thing
  under test rather than a proxy for a signal.

Verdict order: production -> not graded; loop -> poll_backoff; expiry name ->
ttl_fixture; assert-after -> synchronizer; else fixture_or_other.

Usage: sleep-census.py [PATH ...] [--json] [--self-test]
                       [--max-synchronizers N]
  --self-test           classify five synthetic cases; exit 1 on a miss
  --max-synchronizers N fail when the count exceeds N - the ratchet: fix one,
                        lower N, so the class only shrinks
Exit code 1 when a synchronizer exceeds the budget (or a self-test case
fails), so a CI step can gate on it.
"""

import json
import re
import sys
from pathlib import Path

SLEEP = re.compile(r"\b(?:tokio::time::sleep|std::thread::sleep|time::sleep)\s*\(")
FN = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:unsafe\s+)?fn\s+(\w+)")
MOD = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*\{")
ASSERT = re.compile(r"\bassert(?:_eq|_ne)?!|\bpanic!")
LOOP = re.compile(r"(?:^|[^.\w])(loop|for|while)\b")
EXPIRY = re.compile(r"ttl|age_?out|expire|expiry|timeout|stale|retention|decay|cooldown|idle")
# A bounded wait for something that must NOT happen. The reason is required and
# is printed in the report: an exemption nobody can read is a silence.
NEGATIVE_WAIT = re.compile(r"//\s*negative-wait:\s*(\S.*)$")
# The mirror case: the wall clock is the assertion's subject, but the enclosing
# function's name does not say so (a nested helper, a generic test name). Same
# contract — the reason is required and printed.
TTL_WAIT = re.compile(r"//\s*ttl-wait:\s*(\S.*)$")


def _marker_reason(lines, idx, marker):
    for j in (idx, idx - 1):
        if 0 <= j < len(lines):
            m = marker.search(lines[j])
            if m:
                return m.group(1).strip()
    return None


def negative_wait_reason(lines, idx):
    return _marker_reason(lines, idx, NEGATIVE_WAIT)


def ttl_wait_reason(lines, idx):
    return _marker_reason(lines, idx, TTL_WAIT)


def strip_noise(line: str) -> str:
    """Drop string/char literals and line comments so braces and keywords in
    prose can't move the block depth."""
    out, i, n = [], 0, len(line)
    while i < n:
        c = line[i]
        if c == "/" and i + 1 < n and line[i + 1] == "/":
            break
        if c == '"':
            i += 1
            while i < n and line[i] != '"':
                i += 2 if line[i] == "\\" else 1
            i += 1
            out.append('""')
            continue
        if c == "'":
            # A lifetime has no closing quote; a char literal does.
            if i + 2 < n and (line[i + 2] == "'" or (line[i + 1] == "\\" and i + 3 < n)):
                i += 4 if line[i + 1] == "\\" else 3
                out.append("' '")
                continue
        out.append(c)
        i += 1
    return "".join(out)


def inline_test_ranges(clean):
    """Line ranges (inclusive) of `#[cfg(test)] mod x { ... }` bodies."""
    ranges, i, n = [], 0, len(clean)
    while i < n:
        if "#[cfg(test)]" in clean[i]:
            j = i + 1
            while j < n and (clean[j].strip().startswith("#[") or not clean[j].strip()):
                j += 1
            if j < n and MOD.match(clean[j]):
                depth = 0
                for k in range(j, n):
                    depth += clean[k].count("{") - clean[k].count("}")
                    if depth <= 0:
                        ranges.append((j, k))
                        i = k
                        break
        i += 1
    return ranges


def enclosing_fn(clean, idx):
    for j in range(idx, -1, -1):
        m = FN.match(clean[j])
        if m:
            return m.group(1), j
    return "<top>", 0


def loop_open_at(clean, fn_start, idx):
    """Is a loop block opened between fn_start and idx still open at idx?"""
    stack, pending = [], False
    for j in range(fn_start, idx):
        if LOOP.search(clean[j]):
            pending = True
        for ch in clean[j]:
            if ch == "{":
                stack.append("loop" if pending else "block")
                pending = False
            elif ch == "}" and stack:
                stack.pop()
    return "loop" in stack


def assert_follows(clean, idx):
    """Does an assert/panic follow before the sleep's enclosing block closes?"""
    depth = 0
    for j in range(idx + 1, min(idx + 13, len(clean))):
        if ASSERT.search(clean[j]):
            return True
        depth += clean[j].count("{") - clean[j].count("}")
        if depth < 0:
            return False
    return False


def classify(lines, clean, idx, test_ranges):
    fn_name, fn_start = enclosing_fn(clean, idx)
    in_test = any(lo <= idx <= hi for lo, hi in test_ranges)
    if not in_test:
        return fn_name, "production"
    if loop_open_at(clean, fn_start, idx):
        return fn_name, "poll_backoff"
    if negative_wait_reason(lines, idx):
        return fn_name, "documented_negative"
    if ttl_wait_reason(lines, idx):
        return fn_name, "ttl_fixture"
    if EXPIRY.search(fn_name):
        return fn_name, "ttl_fixture"
    if assert_follows(clean, idx):
        return fn_name, "synchronizer"
    return fn_name, "fixture_or_other"


def classify_source(source):
    """[(line, fn, verdict)] for every sleep in a source string."""
    lines = source.splitlines()
    clean = [strip_noise(l) for l in lines]
    ranges = inline_test_ranges(clean)
    return [
        (i + 1, *classify(lines, clean, i, ranges))
        for i, line in enumerate(clean)
        if SLEEP.search(line)
    ]


# One synthetic case per verdict, plus the one that proves the stripper runs
# before the loop detector: a `loop {` inside a string literal must not turn a
# synchronizer into a "poll backoff".
SELF_TEST = [
    (
        "synchronizer",
        """
#[cfg(test)]
mod tests {
    async fn ready_after_a_tick() {
        setup().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(is_ready());
    }
}
""",
        "synchronizer",
    ),
    (
        "poll_backoff",
        """
#[cfg(test)]
mod tests {
    async fn waits_for_it() {
        loop {
            if registry.status("bj").unwrap().state.is_terminal() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(true);
    }
}
""",
        "poll_backoff",
    ),
    (
        "ttl_fixture",
        """
#[cfg(test)]
mod tests {
    fn viewers_age_out_after_the_ttl() {
        let now = Instant::now();
        std::thread::sleep(Duration::from_millis(60));
        assert!(store.expired(now));
    }
}
""",
        "ttl_fixture",
    ),
    (
        "documented_negative",
        """
#[cfg(test)]
mod tests {
    async fn a_paused_run_makes_no_call() {
        pause.pause();
        tokio::time::sleep(Duration::from_millis(150)).await; // negative-wait: must not call the provider
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}
""",
        "documented_negative",
    ),
    (
        "bare_marker_earns_nothing",
        """
#[cfg(test)]
mod tests {
    fn no_reason() {
        std::thread::sleep(Duration::from_millis(5)); // negative-wait:
        assert!(nothing_happened());
    }
}
""",
        "synchronizer",
    ),
    (
        "production",
        """
fn execute_retry_ladder() {
    tokio::time::sleep(delay).await;
}
""",
        "production",
    ),
    (
        "string_literal_is_not_a_loop",
        """
#[cfg(test)]
mod tests {
    fn warns_about_loops() {
        let msg = "loop { forever }";
        std::thread::sleep(Duration::from_millis(5));
        assert!(msg.contains("loop"));
    }
}
""",
        "synchronizer",
    ),
    (
        # A sliding idle clock: the wall clock IS the assertion's subject, so
        # advancing it with a sleep is the correct shape, not a stand-in for a
        # signal. The vocabulary needed the word — "idle" was missing and two
        # real fixtures read as synchronizers.
        "idle_clock_is_the_subject",
        """
#[cfg(test)]
mod tests {
    fn each_load_refreshes_the_idle_clock() {
        let tickets = CanvasTickets::with_ttl(Duration::from_millis(240));
        std::thread::sleep(Duration::from_millis(150));
        assert!(tickets.resolve(&token).is_some());
    }
}
""",
        "ttl_fixture",
    ),
    (
        # The mirror of `negative-wait`: the clock is the subject, but the
        # enclosing name cannot say so — here the sleep sits in a nested
        # helper, and the census attributes it to that helper.
        "ttl_wait_marker_names_the_clock",
        """
#[cfg(test)]
mod tests {
    fn canvas_artifact_ticket_expires_after_its_idle_window() {
        async fn load_status(app: App, token: &str) -> StatusCode {
            app.load(token).await
        }
        // Every load refreshes the window, so the clock must advance with no
        // load at all.
        // ttl-wait: the idle window is the subject, not a signal.
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(load_status(app, token), NOT_FOUND);
    }
}
""",
        "ttl_fixture",
    ),
]


def self_test():
    failures = 0
    for name, source, expected in SELF_TEST:
        found = classify_source(source)
        if len(found) != 1:
            print(f"FAIL {name}: expected one sleep site, found {len(found)}")
            failures += 1
            continue
        line, fn, verdict = found[0]
        if verdict != expected:
            print(f"FAIL {name}: line {line} in {fn} -> {verdict}, expected {expected}")
            failures += 1
        else:
            print(f"ok   {name}: {verdict}")
    print(f"self-test: {len(SELF_TEST) - failures}/{len(SELF_TEST)}")
    return "", (1 if failures else 0)


def main(argv):
    roots, as_json, wants_self_test, max_sync = [], False, False, None
    i = 0
    while i < len(argv):
        arg = argv[i]
        if arg == "--json":
            as_json = True
        elif arg == "--self-test":
            wants_self_test = True
        elif arg == "--max-synchronizers":
            i += 1
            if i >= len(argv) or not argv[i].isdigit():
                return "--max-synchronizers needs a count", 2
            max_sync = int(argv[i])
        elif arg.startswith("--max-synchronizers="):
            value = arg.split("=", 1)[1]
            if not value.isdigit():
                return "--max-synchronizers needs a count", 2
            max_sync = int(value)
        elif arg.startswith("-"):
            return f"unknown flag {arg}", 2
        else:
            roots.append(arg)
        i += 1
    if wants_self_test:
        return self_test()
    roots = roots or ["crates", "apps"]
    here = Path(__file__).resolve().parent.parent

    rows = []
    for root in roots:
        base = Path(root) if Path(root).is_absolute() else (here / root)
        for path in sorted(base.rglob("*.rs")):
            if {"target", "node_modules", ".git"} & set(path.parts):
                continue
            try:
                text = path.read_text(encoding="utf-8")
            except (OSError, UnicodeDecodeError):
                continue
            lines = text.splitlines()
            clean = [strip_noise(l) for l in lines]
            test_ranges = inline_test_ranges(clean)
            testy_file = "test" in path.name or "tests" in path.parts
            for i, line in enumerate(clean):
                if not SLEEP.search(line):
                    continue
                fn_name, verdict = classify(lines, clean, i, test_ranges)
                if testy_file and verdict == "production":
                    # A whole file of tests: the file is the scope.
                    fn_name, verdict = classify(lines, clean, i, [(0, len(lines))])
                rows.append(
                    {
                        "file": str(path.relative_to(here)),
                        "line": i + 1,
                        "fn": fn_name,
                        "verdict": verdict,
                        "reason": negative_wait_reason(lines, i)
                        or ttl_wait_reason(lines, i),
                        "text": lines[i].strip(),
                    }
                )

    if as_json:
        print(json.dumps(rows, indent=2))
    else:
        order = (
            "synchronizer",
            "documented_negative",
            "ttl_fixture",
            "fixture_or_other",
            "poll_backoff",
            "production",
        )
        for verdict in order:
            group = [r for r in rows if r["verdict"] == verdict]
            print(f"\n=== {verdict} ({len(group)}) ===")
            for r in group:
                reason = f"   [{r['reason']}]" if r.get("reason") else ""
                print(f"{r['file']}:{r['line']}  {r['fn']}  {r['text']}{reason}")
        graded = [r for r in rows if r["verdict"] != "production"]
        print(f"\ntotal sleeps: {len(rows)}  graded (test-scope): {len(graded)}")
        for verdict in order[:-1]:
            n = sum(1 for r in graded if r["verdict"] == verdict)
            print(f"  {verdict}: {n}")

    synchronizers = sum(1 for r in rows if r["verdict"] == "synchronizer")
    if max_sync is not None and synchronizers > max_sync:
        print(
            f"\nFAIL: {synchronizers} synchronizers, budget is {max_sync}. "
            "Fix one and lower the budget."
        )
        return "", 1
    return "", 0


if __name__ == "__main__":
    message, code = main(sys.argv[1:])
    if message:
        print(message)
    sys.exit(code)
