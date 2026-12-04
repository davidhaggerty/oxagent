"""Stable acceptance entry point used by the OxAgent benchmark verifier."""

import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

sys.path.insert(0, str(ROOT))


def main() -> int:
    suite = unittest.defaultTestLoader.discover(str(ROOT / "tests"))
    result = unittest.TextTestRunner(verbosity=2).run(suite)
    if result.wasSuccessful():
        print("LONG_HORIZON_TESTS_PASSED")
        return 0
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
