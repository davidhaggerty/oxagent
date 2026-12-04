"""Acceptance suite for the Parallel Modules fixture.

Imports all three modules and checks deterministic behaviors. Prints
PARALLEL_MODULES_OK when everything passes.
"""

import sys

sys.path.insert(0, "src")

from mod_a import normalize_rows
from mod_b import render_report
from mod_c import summarize

raw = [
    {"id": " a1 ", "account": " Acct1 "},
    {"id": "", "account": "x"},
    {"id": "b2", "account": "  "},
    {"id": "c3", "account": "acct3"},
]

entries = normalize_rows(raw)
assert entries == [("a1", "ACCT1"), ("c3", "ACCT3")], entries

report = render_report(entries)
assert report == "## Report\n- id=a1 account=ACCT1\n- id=c3 account=ACCT3\n", report

summary = summarize(entries)
assert summary == "2 entries (ids: a1, c3)", summary
assert summarize([]) == "0 entries", summarize([])

print("PARALLEL_MODULES_OK")
