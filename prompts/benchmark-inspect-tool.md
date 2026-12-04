Read OxMark benchmark state — definitions, runs, scorecards, targets, and authoring metadata. Read-only; safe in plan mode. Use this (not `benchmark_control`) whenever the user only wants to *see* something about benchmarks. `action` selects what to read:

- **list_definitions** — stored definitions as SUMMARY rows (id, name, version, task count, task ids/titles). Task prompts never ride these rows; the depth read is **get_definition**.
- **get_definition** — one full definition (`benchmark_id`), tasks included; `task_id` narrows to one task. A definition's exact shape for authoring comes from here, not from re-fetching lists.
- **list_runs** — recent runs, newest first, as SUMMARY rows. Narrow with `benchmark_id`, `target_agent`, `status`, and page with `limit` (default 25, max 250) / `offset`. The depth read is **get_run**.
- **get_run** — one run in full (`run_id`, full id or short prefix): task runs, scoring details, and the definition snapshot the run executed. Set `wait_seconds` (≤600) to block-poll until terminal — use it after `benchmark_control` `run` to wait in one call.
- **scorecard** — a finished run's scorecard (`run_id`); `format` is `markdown` (default) or `json`.
- **list_targets** — the configured target agents a `run` can name, including `auto`. Each row carries `provider_type` AND `base_url` — check `base_url` before assuming a run costs credits; a profile labeled `cloud` can still point at localhost.
- **authoring** — the authoring payload for building custom benchmarks: templates with true task counts, fixture kinds, scoring-rule presets, the `harness_features` → broker table, `command_policy` semantics, verification constraints, task-shape recipes, one complete example task per fixture kind, and the starter scaffold. With no `section` it returns a short index; pass `section` (an id from that index, or `all`) to fetch one — e.g. `section=scoring` when you only need the rule presets.

Terminal run statuses are `complete`, `partial`, `failed`, and `cancelled`; everything else is still in progress.
