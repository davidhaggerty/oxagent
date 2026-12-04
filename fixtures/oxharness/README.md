# OxHarness Fixtures

Deterministic fixtures for the `oxharness-6` tool-surface capability suite:

- `corpus/` — 16 log shards; one planted beacon line, a fixed error-code census
- `exec/` — a deterministic 100k-step computation
- `artifact/` — manifest → exact-format report (write axis)
- `edit/` — surgical config refresh with decoys (edit axis)
- `chain/` — node corpus → per-region maxima report (read→aggregate→write chain)

Grade scripts (`grade.py`) are harness-side graders run by verification commands; they are protected paths.

**Measured band (2026-10-20).** The free model class
(`minimax/minimax-m3.1-flash:free`) against this suite — a fork of the
current template (`oxharness-6-free-v2`), one sample per cell. The budget
rides beside every verdict, because a verdict without the turns it was given
is half a verdict:

| Task | Axis | Verdict | Turns (of the cap) | Tokens the cell spent |
|---|---|---|---|---|
| `needle_retrieval` | search | passed | 4 of 6 | 11,137 |
| `deterministic_compute` | exec | passed | 7 of 6 ⚠ | 29,724 |
| `artifact_synthesis` | write | passed | 5 of 10 | 20,260 |
| `surgical_edit` | edit | passed | 5 of 10 | 19,780 |
| `chain_report` | read→aggregate→write | passed | 7 of 12 | 24,387 |
| `pattern_census` | exact aggregation | passed | 7 of 12 | 92,305 |

**6 of 6 — 100%: the class saturates this suite.** That number is new, and
it is the honest one. The suite used to read **5 of 6 (83.3%)** — inside
the 5–95% signal band — because the exact-aggregation cell ran on **six**
iterations and the model was cut off mid-check: it counted every shard,
wrote a per-shard table that adds to 37, and then reported `ERR_LINES=35`,
after 77,221 tokens of re-checking a search it had already done correctly.
The band was reading the cell's budget, not the class.

**The census cell's budget now fits its shape (2026-10-20).** Sixteen shards
counted and then the table re-summed is a two-look job, so the cell carries
the free-tier ladder's budget for the same census — **twelve** iterations
and 600 s. Measured on that budget, the same class, the same corpus and the
same pattern **pass**: seven iterations, fourteen tool calls, `ERR_LINES=37`
answered inside the cap. The budget no longer decides the cell, so the
verdict is the model's.

**What the saturation means (2026-10-20).** With the aggregation cell
calibrated, nothing in this suite separates the free class from itself: the
class's floor is not in aggregation, and it is not in the coding ladder
either (the free-tier ladder saturates at 7 of 7). A suite at 100% ranks
nothing, so the instrument's next job here is a **shape** this class does
not already clear — not a tighter budget on a cell it passes.

**One cell is still budget-bound (2026-10-20).** `deterministic_compute`
answered on the loop's recovery turn — seven iterations against a six-iteration
cap — after three `process_exec` calls that failed (`work_failed`). It
passed, so its verdict is the model's, but the cell had no room to fix a
failing command: its cap is a candidate for the same treatment the census
cell just got.

The census task grants search tools only (no `process_exec`) — the exec axis
is a task of its own (`deterministic_compute`, which the same model passes
when a process is available).

**A note on stored suites.** A stored definition is immutable once it has
runs, so the operator's `oxharness-6-free` still carries the six-iteration
census cell and keeps reading 5 of 6. The calibrated suite is the fork
`oxharness-6-free-v2`; the ladder's rung of the same census is
`fixtures/free-tier-ladder/README.md`.
