Create, run, cancel, and label OxMark benchmarks; use `benchmark_inspect` to *see* anything. Each `action` uses its own fields; shapes and examples: `benchmark_inspect` `authoring`.

- **create** — upsert a definition from `template`, `definition`, `scaffold`, or `from_path` (JSON file — the path for large definitions). `new_id` forks it under a new suite id (the same tasks).
- **validate** — dry-run the authoring check without persisting.
- **upsert_task** — insert/replace task(s) in a stored definition; fill suites in `tasks` batches.
- **create_fixture** — materialize a fixture (preset `fixture_kind` or custom `fixture_files`).
- **run** — queue a run; returns `queued`. Wait with `benchmark_inspect` `get_run` `wait_seconds`; check `list_targets` before assuming a run costs credits.
- **cancel** — stop a run. **delete_run** / **delete_definition** — remove a row. **label** — set/clear a run's label.

Mutates state: each call pauses for approval under `prompt`; not in plan mode.
