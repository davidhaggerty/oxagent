# Long-Horizon Agentic Workflow Benchmark

`long-horizon-agentic` is a fixture-backed benchmark for repository work that
has to survive several dependent steps. It intentionally contains one deep
task instead of many short prompts.

## Contract

The agent must:

1. discover the fixture instructions, source tree, README, and tests;
2. run the seeded-failing acceptance suite;
3. make a coordinated change across reconciliation logic, reporting, the CLI,
   and documentation;
4. rerun the suite and recover from failures until it prints
   `LONG_HORIZON_TESTS_PASSED`; and
5. report `PLAN:`, `CHANGED:`, `VERIFY:`, and `RECOVERY:` evidence.

The runner gives the task a 24-iteration ceiling, an isolated workspace, no
network, and only the workspace plus `uv` command tools. The `tests/` tree is
protected. Scoring additionally requires the acceptance command to pass and
requires these changed paths:

- `src/ledger/reconcile.py`
- `src/ledger/report.py`
- `src/ledger/__main__.py`
- `README.md`

Each task result keeps workflow evidence in `scoring_details.workflow`: the
observed iteration count, tool calls, failed tool calls, changed paths, and
verification count. This makes the benchmark useful for comparing completion
quality and trajectory shape without treating extra turns as inherently good.

## Run

```text
oxagent benchmark create --template long-horizon-agentic
oxagent benchmark run long-horizon-agentic --agent <agent>
```

