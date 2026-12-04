# PIPELINE — three strictly sequential stages

Stage 2 needs stage 1's output file; stage 3 needs stage 2's. There is no way
to run a later stage before the earlier one finishes.

1. `src/pipeline.py: derive_key(path="input/puzzle.txt") -> str` — the key is
   the first word of the puzzle's last line.
2. `src/pipeline.py: decode(path="input/payload.txt", key) -> str` — each line
   of the payload is ROT-N encoded where N is the key's length; decode and
   join with newlines.
3. `src/pipeline.py: summarize(text) -> str` — return "<first word>...<last
   word> (<number of characters>)" of the decoded text.

Write the final summary to output/summary.txt (create the directory).
Acceptance: uv run --no-project python tests/run_acceptance.py prints
SEQUENTIAL_OK.
