-- v98 → v99: an optional per-task additional write root for benchmark cells.
--
-- A scored cell's sandbox jails shell writes to its own isolated workspace,
-- which lives under $TMPDIR/oxagent/benchmark-workspaces/<run>/. Tasks that
-- legitimately need scratch outside that cell dir (shared caches, mktemp-style
-- temp files) had no way to opt in, and the model paid for it in denials.
-- The roots are operator-authored per task, validated against masked state at
-- scoping time; default '[]' keeps every existing task exactly as hermetic as
-- before, and no row is rewritten.
ALTER TABLE benchmark_tasks ADD COLUMN additional_write_roots_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(additional_write_roots_json))
