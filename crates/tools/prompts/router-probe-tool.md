# router_probe — ask the live router engine which brain handles each message

Classifies messages through the production Auto-mode router engine and returns
its decisions. A **read-only probe of the live engine** — use it when a task
asks what the router *would* do, or when you must report the engine's routing
rather than your own judgment.

`messages`: array of `{message, has_attachments?}` (1–20), each classified
independently; `has_attachments` mirrors the vision signal the production
router receives at launch.

One result line per message in input order:

```
N: S|B (agent: <profile>, strategy: <engine>, confidence: <0..1>, rationale: <reason>)
```

followed by a final line with every role in order:

```
ROUTING: S, S, B, B, B
```

`S` = small brain, `B` = big brain. Copy the `ROUTING:` line verbatim when the
task grades it. The engine never fails to decide (the prompt engine degrades
to the deterministic heuristic on provider/parse failure), and its decisions
are authoritative for the probe — report them faithfully even when they differ
from what you would have chosen.
