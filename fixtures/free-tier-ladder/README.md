# Free-Tier Ladder fixtures

Deterministic fixtures for the `free-tier-ladder` template — the graduated
rungs the free model class (the overnight agents: `minimax…free`,
`ling…free`, `step-5-preview-free`) can be measured on.

Each rung is a stub to complete plus an acceptance suite that is the source
of truth. The suite prints the rung's pass marker only when every check
passes; any failure exits non-zero without printing it. (Rung 7 has no stub:
its deliverable is a count, and the same protocol grades it.)

| Rung | Task | What it measures |
|---|---|---|
| 1 | `slugify` | a precise, single-function spec: follow the rules exactly |
| 2 | `top_k` | ordering under a tie-break rule — the sort is the task |
| 3 | `parse_levels` | parse, filter and aggregate in one pass, with edge cases |
| 4 | `config` | a twelve-clause spec where every clause has to hold — the defaults, the coercions, the drops and the collisions |
| 5 | `ledger` | exact decimal money — the half-to-even rounding, the signed zero, and a split whose parts have to add up |
| 6 | `contract` | the contract *is* the tests: the rules live in the acceptance suite, so the work is reading a specification written as checks and implementing every one of them |
| 7 | `census` | exact aggregation over a corpus, with no process to add with: the count is the model's own arithmetic |

**Rung 7 is a different shape.** The six coding rungs are all "a stub plus
an acceptance suite": the model writes code to a spec, and the harness runs
the suite. Rung 7 is the tool surface instead — a corpus to search, a count
to make, a report to write, and **no process to make the count with**.

The census rung ports the repo's corpus census into this ladder. Its fixture
is the instrument's own corpus — the same sixteen shards, byte for byte, as
`fixtures/oxharness/corpus/` — and its answer is that corpus's pinned census
(37 lines carry an `ERR-` code of exactly four digits). The tool surface is
**search and write, with no process in it**: the count is the model's own
arithmetic. The grader is the ladder's usual protocol — a protected
acceptance suite that prints `FREETIER_CENSUS_PASS` only when the report's
count is exactly the corpus's — and the corpus is protected too, so a cell
that edits the corpus to match its own number fails.

The rung's scale and its grader come from the instrument, never from what
the model happens to fail: a rung tuned until the model breaks measures the
tuning, not the model. Its budget (twelve iterations, 600 s) was chosen
before the run, from the shape's own weight — sixteen shards to count and a
second look to afford — not from what the model turned out to do.

**Measured band (2026-10-20).** Five live runs against the free class
(`minimax/minimax-m3.1-flash:free`, one sample per cell: the operator's own
`free-tier-ladder` and `free-tier-ladder-v2` suites, plus three forks of this
template — `free-tier-ladder-v3` (five rungs), `free-tier-ladder-v4` (all
six) and `free-tier-ladder-v5` (all seven)):

| Rung | Verdict | Tokens the cell spent |
|---|---|---|
| `top_k` | passed | 29,641 – 56,398 |
| `slugify` | passed | 43,898 – 60,242 |
| `parse_levels` | passed | 81,655 – 94,000 |
| `census` | passed | 126,085 (the seven-rung run) |
| `contract` | passed | 116,671 – 340,011 |
| `config` | passed | 171,663 – 261,303 |
| `ledger` | passed | 284,974 – 446,110 |

**7 of 7.** The free class solves every rung the ladder offers, the seventh
included: a precise spec, an ordering with a tie-break, a
parse-filter-aggregate pass, a twelve-clause normalizer, exact decimal
money, a contract written as checks, and exact aggregation over a
sixteen-shard corpus with no process to add with. It solved each new
*shape* on the first try, and the seventh shape took 28 tool calls and
126,085 tokens to get right: the model built the per-shard table (3, 4, 3,
2, 4, 7, 4, 3, 3 — and six shards with no error lines at all), cross-checked
it with a second, broader sweep, and wrote the total.

So the ladder's pass rate is still a set of ceilings, and its signal is its
**cost column**: the spread runs from 30,784 tokens (the ordering rung) to
340,011 (the contract rung) — **eleven times** — with the census rung the
fourth cheapest at 126,085. Read the ladder's cost column, not its pass
rate.

**The "floor" was a reading of a tighter cell, not of the class
(2026-10-20).** The repo's **tool-surface** ladder (`oxharness-6`) read
**5 of 6 — 83.3%** for the same free class, and the cell it failed was the
*same corpus and the same pattern*: the model counted every shard correctly
and then mis-summed its own table (37 → 35). That cell ran on six iterations
and 13 tool calls. The ladder's census rung runs on twelve, and the same
class — same corpus, same pattern, same no-process surface — answered **37**
in nine iterations and 28 tool calls, finishing inside its budget. The two
cells differ in three ways at once (the budget, the deliverable — a response
against a file — and the work done), so the honest reading is not "the class
cannot add ten small numbers" but "**the class's aggregation is
budget-sensitive**: it lands when the budget affords a second look, and that
earlier verdict was as much a reading of six turns as of the model."

**And the tool-surface cell now carries the same budget (2026-10-20).** The
`oxharness-6` census cell was given the ladder's twelve iterations, and the
same class then **passes** it — seven iterations, fourteen tool calls,
`ERR_LINES=37` answered inside the cap. So the question this ladder was
built to answer is settled: the class's floor is **not** in exact
aggregation, and it is not in code-to-spec either. Both suites now read
saturated for this class (7 of 7 here, 6 of 6 there) — which means the
instrument's next job is a **shape** this class does not already clear, not
a tighter budget on a cell it passes. A report that quotes a rung's verdict
without its iteration budget quotes half the fact; the tool-surface suite's
own band is in `fixtures/oxharness/README.md`.

So the graduation this ladder was reaching for — a change of **shape** — did
not move the pass rate either: a model that writes code to a spec and a
model that searches a corpus and adds up what it finds are the same
capability to this class, at the budgets the ladder can afford. The ladder
still saturates, and the floor it has not found is not a shape the ladder
can host by asking for a harder one.

Where the model's budget goes: the first run spent 13 of its 31 tool calls on
policy denials (`ls -R .`, `git status`, `python3 -c …`) — turn budget spent
on the policy instead of the task. The rungs' command policy now admits the
read-only inspection a coding agent reaches for, and on the six-rung run
**not one of the model's 99 tool calls was denied** (the run before it: 15 of
53, 28.3%).

**The graders are protected paths.** `tests/`, `README.md` and the census
rung's `corpus/` are declared protected by the template's tasks: a cell that
edits the grader fails the cell even when the tampered grader prints the
marker.

**Placement contract:** a run-time `fixture_ref` resolves under the
configured agent workspace root (`agent.workspace` in the gateway config),
not this repository. The template ships the scaffold
(`fixture_scaffolds` → `free-tier-ladder`), so a suite created from the
template is runnable the moment it exists — no manual copy.
