-- v59 → v60: swarm parallelism metric (F-SWARM-08) — the child's final
-- OxLoop iteration count on `swarm_children`, stamped from the terminal
-- progress event. NULL = no terminal event seen; the metric excludes the
-- child. Non-destructive: one nullable column, existing rows unaffected.
ALTER TABLE swarm_children ADD COLUMN steps INTEGER;
