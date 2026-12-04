"""Normalize ledger entries and compare expected data with actual data."""

from dataclasses import dataclass
from typing import Any, Iterable


@dataclass(frozen=True)
class Entry:
    identifier: str
    account: str
    cents: int


def parse_entries(rows: Iterable[dict[str, Any]]) -> list[Entry]:
    """Return normalized entries from JSON-like records."""

    entries: list[Entry] = []
    for row in rows:
        identifier = str(row["id"]).strip().upper()
        account = str(row["account"]).strip().lower()
        if not identifier or not account:
            raise ValueError("entry id and account are required")
        entries.append(Entry(identifier, account, int(row["cents"])))
    return entries


def reconcile(expected: Iterable[Entry], actual: Iterable[Entry]) -> dict[str, Any]:
    """Compare two entry collections.

    The starter implementation intentionally handles only missing and extra
    entries. The benchmark task asks the agent to complete mismatch handling,
    duplicate protection, and deterministic result ordering.
    """

    expected_by_id = {entry.identifier: entry for entry in expected}
    actual_by_id = {entry.identifier: entry for entry in actual}
    missing = sorted(set(expected_by_id) - set(actual_by_id))
    extra = sorted(set(actual_by_id) - set(expected_by_id))
    return {
        "missing": missing,
        "extra": extra,
        "mismatched": [],
    }
