#!/usr/bin/env python3
"""Find frontend modules that nothing imports.

A vanilla-JS app has no bundler-enforced entry graph, so a module can be
deleted from every call site and still sit in the tree, imported by nothing,
for months. This census resolves the app's static references and reports the
modules left over.

It deliberately understands every shape the app uses to reach a module, because
each one has produced a false orphan in a naive scan:

* `import … from "./x.js"` and the barrel re-export `export … from "./x.js"`
* the side-effect import with no binding: `import "./x.js"`
* a dynamic `import("./x.js")`
* a worker built from a URL: `new Worker(new URL("./x.js", import.meta.url))`
* an asset reference: `new URL("./x.js", import.meta.url)`
* a `<script src>` in `index.html`

Entry points are not orphans: `main.js`, any `*.bench.js` manual harness, and
`setup.js`. Test files (`*.test.js`) are excluded from both sides — the harness
loads them by path.

Usage:
    scripts/dead-module-census.py [--max-orphans N] [--verbose]
    scripts/dead-module-census.py --self-test
"""

from __future__ import annotations

import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
APP = ROOT / "apps" / "oxagent-desktop-tauri"
SOURCE = APP / "src"

FROM = re.compile(r"""\b(?:from|import)\s*["']([^"']+)["']""")
DYNAMIC = re.compile(r"""import\s*\(\s*["']([^"']+)["']\s*\)""")
WORKER = re.compile(
    r"""new\s+(?:Worker|SharedWorker)\s*\(\s*new\s+URL\s*\(\s*["']([^"']+)["']"""
)
ASSET_URL = re.compile(r"""new\s+URL\s*\(\s*["']([^"']+)["']\s*,\s*import\.meta\.url""")
HTML_SCRIPT = re.compile(r"""<script[^>]+src=["']([^"']+)["']""")

ENTRY_NAMES = {"main.js", "setup.js"}
ENTRY_SUFFIXES = (".bench.js",)


def specifiers_in(text: str) -> list[str]:
    found: list[str] = []
    for pattern in (FROM, DYNAMIC, WORKER, ASSET_URL):
        found.extend(pattern.findall(text))
    return found


def resolve(importer: pathlib.Path, specifier: str) -> pathlib.Path | None:
    if not specifier.startswith("."):
        return None
    cleaned = specifier.split("?")[0].split("#")[0]
    target = (importer.parent / cleaned).resolve()
    candidates = [target]
    if target.suffix != ".js":
        candidates.append(target.with_name(target.name + ".js"))
    candidates.append(target / "index.js")
    for candidate in candidates:
        if candidate.is_file() and candidate.suffix == ".js":
            return candidate
    return None


def is_entry(path: pathlib.Path) -> bool:
    return path.name in ENTRY_NAMES or path.name.endswith(ENTRY_SUFFIXES)


def collect() -> tuple[list[pathlib.Path], set[pathlib.Path]]:
    every = [path for path in sorted(SOURCE.rglob("*.js")) if path.is_file()]
    # Candidates for the orphan report exclude tests, but imports are read from
    # EVERY module: a helper imported only by a test is still used.
    modules = [path for path in every if ".test." not in path.name]
    imported: set[pathlib.Path] = set()
    for module in every:
        try:
            text = module.read_text(encoding="utf-8")
        except (UnicodeDecodeError, OSError):
            continue
        for specifier in specifiers_in(text):
            resolved = resolve(module, specifier)
            if resolved is not None:
                imported.add(resolved)

    index = APP / "index.html"
    if index.is_file():
        for specifier in HTML_SCRIPT.findall(index.read_text(encoding="utf-8")):
            resolved = resolve(index, specifier)
            if resolved is not None:
                imported.add(resolved)
    return modules, imported


def self_test() -> int:
    sample = """
import "./web/bootstrap.js";
import { a } from "./lib/a.js";
export { b } from "./lib/b.js";
const dynamic = await import("./lib/c.js");
const worker = new Worker(new URL("./lib/d.js", import.meta.url));
const asset = new URL("./lib/e.js", import.meta.url);
"""
    found = sorted(set(specifiers_in(sample)))
    expected = [
        "./lib/a.js",
        "./lib/b.js",
        "./lib/c.js",
        "./lib/d.js",
        "./lib/e.js",
        "./web/bootstrap.js",
    ]
    if found != expected:
        print(f"self-test specifiers: {found}", file=sys.stderr)
        return 1
    checks = [
        (is_entry(pathlib.Path("main.js")), True),
        (is_entry(pathlib.Path("setup.js")), True),
        (is_entry(pathlib.Path("benchmarks.bench.js")), True),
        (is_entry(pathlib.Path("router.js")), False),
        (resolve(pathlib.Path("src/a.js"), "react") is None, True),
    ]
    for index, (condition, expected_value) in enumerate(checks, start=1):
        if condition != expected_value:
            print(f"self-test {index} failed", file=sys.stderr)
            return 1
    print(f"dead module self-test: {len(expected) + len(checks)} checks passed")
    return 0


def main() -> int:
    if "--self-test" in sys.argv:
        return self_test()

    maximum = 0
    if "--max-orphans" in sys.argv:
        maximum = int(sys.argv[sys.argv.index("--max-orphans") + 1])

    modules, imported = collect()
    orphans = [
        path for path in modules if path not in imported and not is_entry(path)
    ]
    orphans.sort(key=lambda path: path.stat().st_size, reverse=True)
    for path in orphans:
        relative = path.relative_to(ROOT)
        print(f"{path.stat().st_size:7d} bytes  {relative}")
    print(f"dead modules: {len(orphans)} orphan(s) of {len(modules)} (max {maximum})")
    return 0 if len(orphans) <= maximum else 1


if __name__ == "__main__":
    raise SystemExit(main())
