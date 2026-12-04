#!/usr/bin/env python3
"""Instruction authoring checks; runtime limits are configurable, not hardcoded here."""
import pathlib
import sys
import unittest

# Leave room for other tiers within the runtime's default 32 Ki-character
# instruction budget. Bytes bound individual files; characters bound the pair.
FILES = {"AGENTS.md": 21000, "apps/oxagent-desktop-tauri/AGENTS.md": 18000}
PAIR_CHARS = 28000
PREFIX_CHARS = 1600


def check(root):
    errors = []
    texts = {}
    for relative, limit in FILES.items():
        path = root / relative
        if not path.is_file():
            errors.append(f"Missing {relative}")
            continue
        text = path.read_text(encoding="utf-8")
        texts[relative] = text
        if len(text.encode("utf-8")) > limit:
            errors.append(f"{relative} exceeds {limit} bytes; move detail to runtime docs")
    if len(texts) == 2 and sum(map(len, texts.values())) > PAIR_CHARS:
        errors.append(f"Combined instructions exceed {PAIR_CHARS} characters; reserve budget for other tiers")
    for relative, markers in {
        "AGENTS.md": ["bump-version.sh", "Config schema changes", "apps/oxagent-desktop-tauri/AGENTS.md"],
        "apps/oxagent-desktop-tauri/AGENTS.md": ["npm test", "patch("],
    }.items():
        for marker in markers:
            if marker not in texts.get(relative, "")[:PREFIX_CHARS]:
                errors.append(f"{relative}: {marker!r} must be in first {PREFIX_CHARS} verbatim characters (authoring policy)")
    return errors


class Checks(unittest.TestCase):
    def setUp(self):
        import tempfile
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = pathlib.Path(self.temp.name)
        self.nested = self.root / "apps/oxagent-desktop-tauri/AGENTS.md"
        self.nested.parent.mkdir(parents=True)
        (self.root / "AGENTS.md").write_text(
            "bump-version.sh Config schema changes apps/oxagent-desktop-tauri/AGENTS.md\n")
        self.nested.write_text("npm test patch(\n")

    def test_valid(self):
        self.assertEqual(check(self.root), [])

    def test_missing(self):
        self.nested.unlink()
        self.assertTrue(any("Missing" in e for e in check(self.root)))

    def test_prefix_preserves_newlines(self):
        self.nested.write_text("\n" * PREFIX_CHARS + "npm test patch(")
        self.assertTrue(any("verbatim" in e for e in check(self.root)))

    def test_pair_budget(self):
        with (self.root / "AGENTS.md").open("a") as f:
            f.write("a" * 19000)
        with self.nested.open("a") as f:
            f.write("b" * 12000)
        self.assertTrue(any("Combined" in e for e in check(self.root)))

    def test_byte_limit(self):
        with self.nested.open("a") as f:
            f.write("💜" * 5000)
        self.assertTrue(any("bytes" in e for e in check(self.root)))


if __name__ == "__main__":
    if sys.argv[1:] == ["--test"]:
        unittest.main(argv=[sys.argv[0]])
    else:
        root = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else pathlib.Path(__file__).resolve().parent.parent
        errors = check(root)
        for error in errors:
            print(error, file=sys.stderr)
        if errors:
            sys.exit(1)
        for name in FILES:
            text = (root / name).read_text(encoding="utf-8")
            print(f"{name}: {len(text.encode('utf-8'))} bytes, {len(text)} characters")
        print("Instruction size, combined budget reserve, and safety-rule placement: OK")
