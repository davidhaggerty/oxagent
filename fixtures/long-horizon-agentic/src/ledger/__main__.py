"""Command-line entry point for JSON reconciliation requests."""

import json
import sys

from .reconcile import parse_entries, reconcile
from .report import render_report


def main() -> int:
    request = json.load(sys.stdin)
    expected = parse_entries(request["expected"])
    actual = parse_entries(request["actual"])
    print(render_report(reconcile(expected, actual)))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

