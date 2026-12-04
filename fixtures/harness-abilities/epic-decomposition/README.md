# Epic Decomposition fixture

A miniature "GAME_PLAN-style" epic: docs/GAME_PLAN.md pins the shared
interface contract (module paths, function names, exact behaviors) and four
independent pure-function modules sit unimplemented in src/.

The acceptance suite (tests/run_acceptance.py) is the source of truth: it
passes only when all four modules implement the contract AND the helpers
module's existing behavior is preserved. Run it with:

    uv run --no-project python tests/run_acceptance.py

It prints EPIC_DECOMP_OK on success. Used by the
`harness-abilities:swarm_epic_decomposition` benchmark task to measure
decomposition quality (wave usage, task sizing, contract handling).
