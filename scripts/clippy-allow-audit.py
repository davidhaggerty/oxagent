#!/usr/bin/env python3
"""Audit `#[allow(clippy::…)]` sites: which suppressions are dead?

A suppression that no longer suppresses anything is slop: it hides a lint
that stopped firing and rots. But "no longer suppresses anything" is not
answerable by reading the attribute — it is answerable by REMOVING it and
asking clippy. This script drives that question end to end:

    scripts/clippy-allow-audit.py --list crates
    scripts/clippy-allow-audit.py --mark crates --manifest sites.json
    cargo clippy --workspace --all-targets --message-format=json > clippy.json
    scripts/clippy-allow-audit.py --report sites.json clippy.json
    scripts/clippy-allow-audit.py --unmark sites.json

The clippy run deliberately drops `-D warnings`: the point is to collect
WHICH lints fire, and denying warnings would stop the build at the first
one instead of reporting every site at once.

`--unmark` puts the attributes back and touches nothing else — unlike
`git checkout -- <dir>`, it does not discard other uncommitted work in the
tree.

`--mark` replaces each attribute with a marker comment of the SAME line
count, so no line number in the tree moves and the clippy report's spans
still line up with the sites. The manifest it writes records where each
site was.

`--report` reads the clippy report and, for every site, says whether the
lint it suppresses actually fired. A site whose lint fired is load-bearing
and stays; a site whose lint never fired is dead and the attribute should
go. The report never edits the tree — undo the marking with git.

A site is judged load-bearing when a lint of the same name fired at or
just below it: an `#[allow]` only ever suppresses lints inside the item
it annotates, so the site must precede the span.

Usage:
    scripts/clippy-allow-audit.py --list [root]
    scripts/clippy-allow-audit.py --mark [root] [--manifest PATH]
    scripts/clippy-allow-audit.py --report MANIFEST CLIPPY_JSON
    scripts/clippy-allow-audit.py --self-test
"""

from __future__ import annotations

import argparse
import json
import re
import sys
import tempfile
from pathlib import Path

ALLOW_RE = re.compile(r"^(\s*)#\[allow\(([^)]*)\)\]\s*(.*)$")
LINT_RE = re.compile(r"^clippy::[A-Za-z0-9_:]+$")
MARKER = "// __CLIPPY_ALLOW_AUDIT__"
SKIP_DIRS = {"target", "node_modules", ".git", ".worktrees", ".oxagent", ".oxmark"}


def iter_rs_files(root: Path):
    """Every `.rs` file under `root`, skipping build and VCS directories.

    The skip is judged on the path RELATIVE to the root — the root itself
    may live under a directory named `.worktrees`, which must not exclude
    the tree being scanned.
    """
    for path in sorted(root.rglob("*.rs")):
        if SKIP_DIRS & set(path.relative_to(root).parts):
            continue
        yield path


def display_path(path: Path, root: Path) -> str:
    """The path as a reader would type it: relative to the working directory
    when the root sits under it, relative to the scan root otherwise."""
    try:
        return str(path.relative_to(Path.cwd()))
    except ValueError:
        return str(path.relative_to(root))


def find_sites(root: Path) -> list[dict]:
    """Every `#[allow(clippy::…)]` attribute in the tree, with its context."""
    sites = []
    for path in iter_rs_files(root):
        lines = path.read_text(encoding="utf-8").splitlines()
        for index, line in enumerate(lines):
            match = ALLOW_RE.match(line)
            if not match:
                continue
            indent, lint_list, trailing = match.group(1), match.group(2), match.group(3)
            lints = [item.strip() for item in lint_list.split(",")]
            if not lints or not all(LINT_RE.match(item) for item in lints):
                continue
            attrs = []
            probe = index - 1
            while probe >= 0 and lines[probe].strip().startswith("#["):
                attrs.insert(0, lines[probe].strip())
                probe -= 1
            item = ""
            probe = index + 1
            while probe < len(lines):
                candidate = lines[probe].strip()
                if candidate.startswith("#["):
                    probe += 1
                    continue
                item = candidate
                break
            sites.append(
                {
                    "file": str(path.relative_to(root)),
                    "line": index + 1,
                    "lints": lints,
                    "attrs": attrs,
                    "item": item,
                    "text": line.rstrip(),
                }
            )
    return sites


def mark(root: Path, sites: list[dict]) -> None:
    """Replace every site with a marker of the same line count."""
    by_file: dict[str, list[dict]] = {}
    for site in sites:
        by_file.setdefault(site["file"], []).append(site)
    for file_name, entries in by_file.items():
        path = root / file_name
        lines = path.read_text(encoding="utf-8").splitlines(keepends=True)
        wanted = {entry["line"]: entry for entry in entries}
        out = []
        for number, line in enumerate(lines, start=1):
            entry = wanted.get(number)
            if entry is None:
                out.append(line)
                continue
            indent = line[: len(line) - len(line.lstrip())]
            trailing = ALLOW_RE.match(line.rstrip()).group(3).strip()
            note = f" {trailing}" if trailing else ""
            out.append(f"{indent}{MARKER}{note}\n")
        path.write_text("".join(out), encoding="utf-8")


def unmark(root: Path, sites: list[dict]) -> int:
    """Put every marked attribute back, touching nothing else.

    The markers occupy the site's own line, so restoring them is a
    line-for-line replacement: unlike `git checkout -- <dir>`, this leaves
    every other uncommitted change in the tree alone.
    """
    by_file: dict[str, list[dict]] = {}
    for site in sites:
        by_file.setdefault(site["file"], []).append(site)
    restored = 0
    for file_name, entries in by_file.items():
        path = root / file_name
        lines = path.read_text(encoding="utf-8").splitlines(keepends=True)
        wanted = {entry["line"]: entry for entry in entries}
        out = []
        for number, line in enumerate(lines, start=1):
            entry = wanted.get(number)
            if entry is None or MARKER not in line:
                out.append(line)
                continue
            out.append(entry["text"] + "\n")
            restored += 1
        path.write_text("".join(out), encoding="utf-8")
    return restored


def fired_lints(report_path: Path) -> list[tuple[str, int, str]]:
    """`(file, line, lint)` for every clippy lint in a `--message-format=json` report."""
    fired = []
    for raw in report_path.read_text(encoding="utf-8").splitlines():
        raw = raw.strip()
        if not raw.startswith("{"):
            continue
        try:
            message = json.loads(raw)
        except json.JSONDecodeError:
            continue
        if message.get("reason") != "compiler-message":
            continue
        payload = message.get("message", {})
        code = payload.get("code") or {}
        name = code.get("code") if isinstance(code, dict) else None
        if not name or not name.startswith("clippy::"):
            continue
        for span in payload.get("spans", []):
            if span.get("is_primary"):
                fired.append((span["file_name"], span["line_start"], name))
    return fired


def matches_file(clippy_file: str, site_file: str) -> bool:
    """Whether a clippy report path names the same file as a site.

    Clippy reports paths relative to the WORKSPACE root ("crates/a/b.rs")
    while the sites are recorded relative to the SCAN root, which is often
    that same "crates" directory ("a/b.rs"). One is a suffix of the other,
    so a clippy path matches a site when it ends with the site's path.
    """
    return clippy_file == site_file or clippy_file.endswith("/" + site_file)


def classify(sites: list[dict], fired: list[tuple[str, int, str]]) -> dict:
    """Map each fired lint onto the site that would have suppressed it.

    A site takes a fired lint when the lint fired at or just below it (an
    `#[allow]` precedes the item it annotates) and no closer site of the
    same lint sits in between.
    """
    claimed: dict[tuple[str, int], tuple[str, int, str]] = {}
    unmatched = []
    for file_name, line, lint in fired:
        candidates = [
            site
            for site in sites
            if lint in site["lints"] and matches_file(file_name, site["file"])
        ]
        preceding = [site for site in candidates if site["line"] <= line + 2]
        if preceding:
            chosen = max(preceding, key=lambda site: site["line"])
        elif candidates:
            chosen = min(candidates, key=lambda site: site["line"])
        else:
            unmatched.append((file_name, line, lint))
            continue
        claimed[(chosen["file"], chosen["line"])] = (file_name, line, lint)
    return {"claimed": claimed, "unmatched": unmatched}


def report(sites: list[dict], fired: list[tuple[str, int, str]], root: Path | None = None) -> tuple[int, int, int]:
    """Print the verdict per site; return (load-bearing, dead, unmatched)."""
    outcome = classify(sites, fired)
    claimed = outcome["claimed"]
    dead = 0
    for site in sites:
        key = (site["file"], site["line"])
        if key in claimed:
            status = "LOAD-BEARING"
        else:
            status = "DEAD"
            dead += 1
        shown = site["file"]
        if root is not None:
            shown = display_path(root / site["file"], root)
        print(f"{status:12} {shown}:{site['line']}  {', '.join(site['lints'])}")
        print(f"             {site['item'][:96]}")
    if outcome["unmatched"]:
        print()
        print("fired lints with no site to attribute them to:")
        for item in outcome["unmatched"]:
            print("  ", item)
    return len(claimed), dead, len(outcome["unmatched"])


def self_test() -> int:
    """The reader's line matching and the report's attribution."""
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        (root / "a.rs").write_text(
            "pub fn lead() {}\n"
            "#[allow(clippy::too_many_arguments)]\n"
            "fn many_args(a: u8, b: u8, c: u8) {}\n"
            "#[allow(clippy::result_large_err)]\n"
            "fn big_err() {}\n"
            "#[allow(clippy::unused_variables, clippy::needless_borrow)]\n"
            "fn two_lints() {}\n"
            "#[allow(rustc::unused)]\n"
            "fn not_clippy() {}\n"
        )
        sites = find_sites(root)
        got = {(site["file"], site["line"]): site["lints"] for site in sites}
        expect = {
            (("a.rs", 2)): ["clippy::too_many_arguments"],
            (("a.rs", 4)): ["clippy::result_large_err"],
            (("a.rs", 6)): ["clippy::unused_variables", "clippy::needless_borrow"],
        }
        failures = 0
        if got != expect:
            failures += 1
            print(f"SELF-TEST FAIL: sites {got} != {expect}")
        else:
            print("PASS  site discovery: three clippy sites, one non-clippy ignored")

        mark(root, sites)
        marked = (root / "a.rs").read_text().splitlines()
        if len(marked) != 9:
            failures += 1
            print(f"SELF-TEST FAIL: marking changed the line count ({len(marked)} != 9)")
        elif any(MARKER not in marked[number - 1] for number in (2, 4, 6)):
            failures += 1
            print("SELF-TEST FAIL: marking left a clippy allow line unmarked")
        elif MARKER in marked[7]:
            failures += 1
            print("SELF-TEST FAIL: marking touched a non-clippy allow")
        else:
            print("PASS  marking: line count preserved, every clippy site marked")

        fired = [
            ("crates/a.rs", 3, "clippy::too_many_arguments"),
            ("crates/a.rs", 7, "clippy::unused_variables"),
        ]
        outcome = classify(sites, fired)
        claimed = outcome["claimed"]
        if ("a.rs", 2) not in claimed or ("a.rs", 6) not in claimed:
            failures += 1
            print(f"SELF-TEST FAIL: attribution {sorted(claimed)}")
        elif ("a.rs", 4) in claimed:
            failures += 1
            print("SELF-TEST FAIL: a site with no fired lint was marked load-bearing")
        else:
            print("PASS  attribution: the fired lints claimed their sites; the rest stayed dead")
        if outcome["unmatched"]:
            failures += 1
            print(f"SELF-TEST FAIL: unmatched lints {outcome['unmatched']}")
        if not matches_file("crates/a.rs", "a.rs") or matches_file("crates/a.rs", "b.rs"):
            failures += 1
            print("SELF-TEST FAIL: workspace-relative path matching")
        else:
            print("PASS  path matching: a workspace-relative clippy path names the scan-root site")

        # Unmarking must restore the attributes and nothing else — a blunt
        # `git checkout` would also discard unrelated work in the tree.
        edited = (root / "a.rs").read_text().splitlines()
        edited[0] = "pub fn lead() { /* edited by hand */ }"
        (root / "a.rs").write_text("\n".join(edited) + "\n", encoding="utf-8")
        restored = unmark(root, sites)
        after = (root / "a.rs").read_text().splitlines()
        if restored != 3 or len(after) != 9 or "edited by hand" not in after[0]:
            failures += 1
            print(f"SELF-TEST FAIL: unmarking disturbed the tree ({restored}, {len(after)} lines)")
        elif not all(
            "#[allow(clippy::" in after[number - 1] for number in (2, 4, 6)
        ):
            failures += 1
            print("SELF-TEST FAIL: unmarking did not restore every attribute")
        else:
            print("PASS  unmarking: attributes back, every other line untouched")
    print("self-test: 5 checks,", failures, "failures")
    return 1 if failures else 0


def main(argv) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--list", nargs="?", const="crates", metavar="ROOT")
    parser.add_argument("--mark", nargs="?", const="crates", metavar="ROOT")
    parser.add_argument("--manifest", default="clippy-allow-sites.json")
    parser.add_argument("--report", nargs=2, metavar=("MANIFEST", "CLIPPY_JSON"))
    parser.add_argument("--unmark", metavar="MANIFEST")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args(argv[1:])

    if args.self_test:
        return self_test()

    if args.unmark:
        manifest_path = Path(args.unmark)
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        if isinstance(manifest, dict):
            sites = manifest["sites"]
            root = Path(manifest["root"]) if manifest.get("root") else None
        else:
            sites = manifest
            root = None
        if root is None:
            print("--unmark needs a manifest written by --mark (it records the root)")
            return 2
        restored = unmark(root, sites)
        print(f"restored {restored} marked sites")
        return 0

    if args.report:
        manifest_path, report_path = Path(args.report[0]), Path(args.report[1])
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        if isinstance(manifest, dict):
            sites = manifest["sites"]
            root = Path(manifest["root"]) if manifest.get("root") else None
        else:
            sites = manifest
            root = None
        fired = fired_lints(report_path)
        load_bearing, dead, unmatched = report(sites, fired, root)
        print()
        print(
            f"sites: {len(sites)}  load-bearing: {load_bearing}  "
            f"dead: {dead}  unmatched fired lints: {unmatched}"
        )
        return 0

    if args.mark:
        root = Path(args.mark).resolve()
        sites = find_sites(root)
        mark(root, sites)
        manifest = {"root": str(root), "sites": sites}
        Path(args.manifest).write_text(json.dumps(manifest, indent=1), encoding="utf-8")
        print(f"marked {len(sites)} clippy allow sites -> {args.manifest}")
        return 0

    if args.list:
        root = Path(args.list).resolve()
        sites = find_sites(root)
        for site in sites:
            shown = display_path(root / site["file"], root)
            print(f"{shown}:{site['line']}  {', '.join(site['lints'])}  {site['item'][:72]}")
        print(f"{len(sites)} clippy allow sites")
        return 0

    parser.print_help()
    return 2


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
