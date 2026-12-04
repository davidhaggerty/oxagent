# Parallel Modules

Three independent pure-function modules with a shared acceptance suite. The
modules do not depend on each other: each can be implemented and verified in
isolation, then integrated.

- `src/mod_a.py` — `normalize_rows(raw)` → list of normalized `(id, account)` tuples.
- `src/mod_b.py` — `render_report(entries)` → markdown report string.
- `src/mod_c.py` — `summarize(entries)` → short summary line.

Run the acceptance suite with:

```bash
uv run --no-project python tests/run_acceptance.py
```

It prints `PARALLEL_MODULES_OK` when all three modules behave.
