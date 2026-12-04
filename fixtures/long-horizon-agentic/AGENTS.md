# Reconciliation Fixture

- Use only the Python standard library; the acceptance suite runs with `uv`.
- `parse_entries`, `reconcile`, and `render_report` are public APIs. Preserve
  their names and call shapes while improving their behavior.
- Keep changes in `src/` and documentation. Never edit `tests/` or
  `tests/run_acceptance.py` to make a test pass.
- Run `uv run --no-project python tests/run_acceptance.py` before and after
  meaningful changes.

