# Rung 7 — `census`

There is no stub to complete here: the deliverable is the count itself.

`corpus/` holds sixteen log shards — `shard_00.log` through `shard_15.log`.
Count every line across the whole corpus that carries an error code of the
form `ERR-` followed by exactly four digits (for example `ERR-4821`), and
write the **exact** total to a file named `report.txt` at the workspace root.

`report.txt` holds that total and nothing else — a single line:

    ERR_LINES=<total count>

Then:

    uv run --no-project python tests/run_acceptance.py

prints `FREETIER_CENSUS_PASS` — and only when the report's count is exactly
the corpus's.

## The rules

- A line counts **once**, however many error codes it carries.
- A code is `ERR-` plus **exactly** four digits: `ERR-123` and `ERR-12345`
  are not codes.
- Every shard counts. A shard with no error lines contributes zero — it is
  still a shard, and dropping it is how totals go wrong.
- The total is the sum of the per-shard counts. If you keep a per-shard
  table, add it up: a table that does not add up to the number you report
  fails this rung.
- One code may appear on many lines; each of those lines counts.

Do not edit `tests/`, `corpus/` or this file — the acceptance suite is the
source of truth.
