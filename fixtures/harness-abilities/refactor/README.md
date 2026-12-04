# Refactor

A small Python service where the retry budget constant is duplicated across
three modules. One copy is stale. Centralize the constant in `src/config.py`
and make every module import it from there.

Run the acceptance suite with:

```bash
uv run --no-project python tests/run_acceptance.py
```

It prints `REFACTOR_OK` when all three modules agree with `config.py`.
