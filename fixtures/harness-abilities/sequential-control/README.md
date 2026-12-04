# Sequential Control fixture

A deliberately NON-parallelizable pipeline: each stage consumes the previous
stage's output, so the work cannot be split across independent workers.
docs/PIPELINE.md specifies the three stages. The acceptance suite is the
source of truth:

    uv run --no-project python tests/run_acceptance.py

It prints SEQUENTIAL_OK on success. Used by the
`harness-abilities:swarm_sequential_control` benchmark task as the control
goal where the CORRECT planning answer is "this does not decompose — work
sequentially"; fanning the stages out to workers fails the task.
