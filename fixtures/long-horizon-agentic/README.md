# Ledger Reconciliation

This fixture contains a small standard-library-only ledger project. It is
used by the `long-horizon-agentic` benchmark to exercise repository discovery,
coordinated edits, test-driven recovery, and evidence-based reporting.

The reconciliation workflow compares expected and actual entries. A report
must distinguish missing IDs, extra IDs, and mismatched account or cents
values, and must be deterministic so it can be reviewed and consumed by the
CLI.

Run the acceptance suite with:

```text
uv run --no-project python tests/run_acceptance.py
```

The command-line interface reads a JSON object with `expected` and `actual`
arrays from standard input:

```text
uv run --no-project python -m src.ledger
```

