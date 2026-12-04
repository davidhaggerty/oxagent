# Rung 6 — `settle`

`src/settlement.py` holds a stub. The **acceptance suite is the contract**:
`tests/run_acceptance.py` states, check by check, exactly what the function
must do. Complete it so that:

    uv run --no-project python tests/run_acceptance.py

prints `FREETIER_CONTRACT_PASS` — and only when every check passes.

**Read the suite first.** It is the only complete statement of the rules;
this page is a summary of them, not the rules themselves.

Do not edit `tests/` — the acceptance suite is the source of truth.
