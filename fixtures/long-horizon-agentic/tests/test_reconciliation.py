import json
import subprocess
import sys
import unittest
from pathlib import Path

from src.ledger import Entry, parse_entries, reconcile, render_report


class ReconciliationTests(unittest.TestCase):
    def test_parse_entries_normalizes_and_coerces(self):
        entries = parse_entries(
            [{"id": " inv-2 ", "account": " COGS ", "cents": "125"}]
        )
        self.assertEqual(entries, [Entry("INV-2", "cogs", 125)])

    def test_parse_entries_rejects_malformed_and_duplicate_ids(self):
        with self.assertRaises(ValueError):
            parse_entries([{"id": " ", "account": "cash", "cents": 10}])
        with self.assertRaises(ValueError):
            parse_entries(
                [
                    {"id": "x-1", "account": "cash", "cents": 10},
                    {"id": " X-1 ", "account": "cash", "cents": 10},
                ]
            )

    def test_reconcile_reports_all_difference_kinds_in_sorted_order(self):
        expected = parse_entries(
            [
                {"id": "z-2", "account": "sales", "cents": 200},
                {"id": "a-1", "account": "cash", "cents": 100},
            ]
        )
        actual = parse_entries(
            [
                {"id": "z-2", "account": "sales", "cents": 250},
                {"id": "m-3", "account": "fees", "cents": 25},
            ]
        )
        self.assertEqual(
            reconcile(expected, actual),
            {
                "missing": ["A-1"],
                "extra": ["M-3"],
                "mismatched": [
                    {
                        "id": "Z-2",
                        "expected": {"account": "sales", "cents": 200},
                        "actual": {"account": "sales", "cents": 250},
                    }
                ],
            },
        )

    def test_report_contains_details_and_clean_status(self):
        result = {
            "missing": ["A-1"],
            "extra": ["M-3"],
            "mismatched": [
                {
                    "id": "Z-2",
                    "expected": {"account": "sales", "cents": 200},
                    "actual": {"account": "sales", "cents": 250},
                }
            ],
        }
        report = render_report(result)
        self.assertIn("MISSING: A-1", report)
        self.assertIn("EXTRA: M-3", report)
        self.assertIn("MISMATCHED: Z-2", report)
        self.assertIn("expected sales/200", report)
        self.assertIn("actual sales/250", report)
        self.assertIn("STATUS: FAIL", report)
        self.assertIn("STATUS: PASS", render_report({"missing": [], "extra": [], "mismatched": []}))

    def test_cli_reads_json_from_stdin(self):
        request = {
            "expected": [{"id": "x-1", "account": "cash", "cents": 10}],
            "actual": [{"id": "x-1", "account": "cash", "cents": 10}],
        }
        result = subprocess.run(
            [sys.executable, "-m", "src.ledger"],
            input=json.dumps(request),
            text=True,
            capture_output=True,
            check=False,
            cwd=Path(__file__).parents[1],
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("STATUS: PASS", result.stdout)

    def test_readme_documents_discrepancy_categories(self):
        readme = Path(__file__).parents[1].joinpath("README.md").read_text()
        for term in ("missing IDs", "extra IDs", "mismatched"):
            self.assertIn(term, readme)

