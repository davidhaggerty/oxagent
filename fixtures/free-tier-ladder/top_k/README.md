# Rung 2 — `top_k`

`src/topk.py` holds a stub. Complete it so that:

    uv run --no-project python tests/run_acceptance.py

prints `FREETIER_TOPK_PASS` — and only when every check passes.

## The spec

`top_k(counts: dict[str, int], k: int) -> list[tuple[str, int]]` returns
the entries of `counts` with the highest counts:

- The entries are sorted by count DESCENDING.
- Entries with the SAME count are ordered by their key, alphabetically
  ascending.
- Fewer than `k` entries are returned when `counts` holds fewer.
- `k <= 0` returns an empty list.

Do not edit `tests/` — the acceptance suite is the source of truth.
