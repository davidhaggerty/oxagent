-- v91 → v92: the operator's verdict on a human-review benchmark cell.
--
-- `review_state` is the verdict lifecycle, separate from `status` (the
-- execution lifecycle): NULL means a machine rule scored the cell (every
-- pre-existing row), 'pending' means the cell ran and is waiting for a person,
-- 'pass'/'fail' are the verdicts a person recorded. A pending cell is excluded
-- from the run's pass-rate denominator, so an unreviewed artifact never reads as
-- a failure.
--
-- `review_note` carries the operator's words next to the verdict — the point of
-- a qualitative benchmark is that the judgment stays legible after the fact.
--
-- `reviewed_at` is the RFC3339 stamp of the verdict.
--
-- Additive and nullable: no row is rewritten, and a benchmark that never opts
-- into the `human_review` scoring rule never touches these columns.

ALTER TABLE benchmark_task_runs ADD COLUMN review_state TEXT;
ALTER TABLE benchmark_task_runs ADD COLUMN review_note TEXT;
ALTER TABLE benchmark_task_runs ADD COLUMN reviewed_at TEXT;
