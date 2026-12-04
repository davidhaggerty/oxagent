-- v92 → v93: a benchmark definition can carry its own cell fan-out
-- (`cell_concurrency`) so a suite states once how widely its cells should run
-- instead of every launch restating it. Nullable and additive: existing rows
-- read NULL, which means "no definition opinion" — the run inherits
-- `[gateway.runtime] benchmark_cell_concurrency` exactly as before.
ALTER TABLE benchmarks ADD COLUMN cell_concurrency INTEGER;
