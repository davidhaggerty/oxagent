"""Rung 2 — the top entries of a count map.

The stub returns an empty list: every acceptance check that needs the
ranking fails until the function is completed.
"""


def top_k(counts: dict[str, int], k: int) -> list[tuple[str, int]]:
    """Return the `k` entries of `counts` with the highest counts.

    Required semantics:
      - The entries are sorted by count DESCENDING.
      - Entries with the SAME count are ordered by their key,
        alphabetically ascending.
      - Fewer than `k` entries are returned when `counts` holds fewer.
      - `k <= 0` returns an empty list.
    """
    return []
