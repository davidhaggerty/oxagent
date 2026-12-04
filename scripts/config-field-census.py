#!/usr/bin/env python3
"""Config-field census: which config fields does the product actually read?

The Rust reachability census counts ITEMS. The config surface is a
different shape — 99 fields of `Config` and its sections, each one an
operator-facing promise — and nothing measures it. A field that parses,
validates, and is then never read is a promise that keeps nothing, and the
only trace of it is a doc comment.

This census asks the same question the item census asks, one level down:
for every field of every config struct, how many places OUTSIDE
`crates/config` read it?

- **code reads** — `.<field>` in the product. Zero is the lead worth
  reading: the field may be dead, OR it may be a field the product reads
  through a path this scan does not follow (serde, a macro, a
  re-export). Read the source before quoting a number.
- **name mentions** — the field's WIRE name (its `rename`/`alias`, the key
  the operator writes) anywhere in the tree: the schema's own docs, the
  example config, the README. This is the promise surface: a key that is
  documented and never read is the shape of a silent no-op.

Usage:
    scripts/config-field-census.py [root] [--schema PATH] [--all]
    scripts/config-field-census.py --self-test

`--all` prints every field instead of the unread ones only.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

DEFAULT_SCHEMA = "crates/config/src/schema.rs"
SKIP_DIRS = {"target", "node_modules", ".git", ".worktrees", ".oxagent", ".oxmark"}
# A field of a config struct: `pub <name>: <type>` (the type is ignored).
FIELD_RE = re.compile(r"^\s*pub\s+([a-z_][a-z0-9_]*)\s*:")
# A serde attribute on the line(s) above a field.
SERDE_RE = re.compile(r"#\[serde\(([^)]*)\)\]")
RENAME_RE = re.compile(r'rename\s*=\s*"([^"]+)"')
ALIAS_RE = re.compile(r'alias\s*=\s*"([^"]+)"')


def scan_schema(text: str) -> list[dict]:
    """Every field of every serialized config struct in `text`."""
    fields: list[dict] = []
    struct: str | None = None
    in_config_struct = False
    derive_serializable = False
    serde_attrs: list[str] = []
    pending_serde = False

    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("#[derive("):
            derive_serializable = "Serialize" in stripped and "Deserialize" in stripped
            continue
        if stripped.startswith("#[serde("):
            match = SERDE_RE.search(stripped)
            if match:
                serde_attrs.append(match.group(1))
                pending_serde = True
            continue
        struct_match = re.match(r"pub struct (\w+)", stripped)
        if struct_match:
            struct = struct_match.group(1)
            in_config_struct = derive_serializable
            derive_serializable = False
            serde_attrs = []
            pending_serde = False
            continue
        if struct is not None and stripped.startswith("}"):
            struct = None
            in_config_struct = False
            serde_attrs = []
            pending_serde = False
            continue
        if not in_config_struct or struct is None:
            continue
        field_match = FIELD_RE.match(line)
        if not field_match:
            continue
        name = field_match.group(1)
        wire = name
        aliases: list[str] = []
        for attrs in serde_attrs:
            rename = RENAME_RE.search(attrs)
            if rename:
                wire = rename.group(1)
            aliases += ALIAS_RE.findall(attrs)
        fields.append({"struct": struct, "field": name, "wire": wire, "aliases": aliases})
        serde_attrs = []
        pending_serde = False
    return fields


def read_files(root: Path, suffix: str) -> dict[str, str]:
    out: dict[str, str] = {}
    for path in root.rglob(f"*{suffix}"):
        rel = path.relative_to(root)
        if SKIP_DIRS & set(rel.parts):
            continue
        try:
            out[str(rel)] = path.read_text(encoding="utf-8", errors="replace")
        except OSError:
            continue
    return out


def count_reads(corpus: dict[str, str], field: str) -> int:
    """How many places read `<field>` — the `.field` access shape."""
    pattern = re.compile(r"\." + re.escape(field) + r"(?![A-Za-z0-9_])")
    return sum(len(pattern.findall(text)) for text in corpus.values())


def count_mentions(corpus: dict[str, str], names: list[str]) -> int:
    """How many places mention a field by its wire name."""
    total = 0
    for name in names:
        pattern = re.compile(r"(?<![A-Za-z0-9_])" + re.escape(name) + r"(?![A-Za-z0-9_])")
        total += sum(len(pattern.findall(text)) for text in corpus.values())
    return total


def census(root: Path, schema_path: str) -> list[dict]:
    schema_text = (root / schema_path).read_text(encoding="utf-8", errors="replace")
    fields = scan_schema(schema_text)
    code = read_files(root, ".rs")
    docs = read_files(root, ".toml")
    inside = {
        path: text for path, text in code.items() if path.startswith("crates/config/")
    }
    outside = {path: text for path, text in code.items() if not path.startswith("crates/config/")}
    for entry in fields:
        entry["config_reads"] = count_reads(inside, entry["field"])
        entry["code_reads"] = count_reads(outside, entry["field"])
        names = [entry["wire"], *entry["aliases"]]
        entry["name_mentions"] = count_mentions({**code, **docs}, names)
    fields.sort(key=lambda entry: (entry["config_reads"] + entry["code_reads"], -entry["name_mentions"], entry["field"]))
    return fields


def self_test() -> int:
    schema = """
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WidgetConfig {
    /// The widget's name.
    pub name: String,
    #[serde(default, rename = "widget-size")]
    pub size: usize,
    #[serde(default, alias = "old_name")]
    pub title: String,
}
#[derive(Debug, Clone)]
pub struct NotAConfig {
    pub ignored: String,
}
"""
    fields = scan_schema(schema)
    names = [entry["field"] for entry in fields]
    failures = 0
    if names != ["name", "size", "title"]:
        failures += 1
        print(f"SELF-TEST FAIL: fields {names} != ['name', 'size', 'title']")
    else:
        print("PASS  scan: only serialized structs contribute fields")
    by_field = {entry["field"]: entry for entry in fields}
    if by_field["size"]["wire"] != "widget-size":
        failures += 1
        print(f"SELF-TEST FAIL: rename {by_field['size']['wire']}")
    else:
        print("PASS  wire name: a serde rename is the operator's key")
    if by_field["title"]["aliases"] != ["old_name"]:
        failures += 1
        print(f"SELF-TEST FAIL: aliases {by_field['title']['aliases']}")
    else:
        print("PASS  aliases: a serde alias is a second operator spelling")

    corpus = {"a.rs": "let x = cfg.name;\nlet y = cfg.widget_size;\n"}
    if count_reads(corpus, "name") != 1:
        failures += 1
        print("SELF-TEST FAIL: read count for 'name'")
    elif count_reads(corpus, "size") != 0:
        failures += 1
        print("SELF-TEST FAIL: read count for 'size'")
    else:
        print("PASS  reads: only the `.field` access shape counts as a read")

    print(f"self-test: 4 checks, {failures} failures")
    return 1 if failures else 0

def main(argv) -> int:
    root = Path(argv[1] if len(argv) > 1 else ".").resolve()
    if "--self-test" in argv:
        return self_test()
    schema = DEFAULT_SCHEMA
    if "--schema" in argv:
        schema = argv[argv.index("--schema") + 1]
    show_all = "--all" in argv
    fields = census(root, schema)
    unread = [entry for entry in fields if entry["code_reads"] == 0]
    nowhere = [entry for entry in unread if entry["config_reads"] == 0]
    print(f"config fields: {len(fields)}")
    print(f"  read by the product: {len(fields) - len(unread)}")
    print(f"  read only inside crates/config: {len(unread) - len(nowhere)}")
    print(f"  READ NOWHERE (the sharp leads): {len(nowhere)}")
    print(f"{'FIELD':40} {'STRUCT':22} {'WIRE':22} {'CONFIG':>6} {'CODE':>5} {'MENTIONS':>9}")
    for entry in fields if show_all else nowhere:
        print(
            f"{entry['field']:40} {entry['struct']:22} {entry['wire']:22} "
            f"{entry['config_reads']:>6} {entry['code_reads']:>5} {entry['name_mentions']:>9}"
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
