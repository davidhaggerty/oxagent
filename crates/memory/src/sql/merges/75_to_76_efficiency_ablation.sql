-- v75 → v76: efficiency + ablation substrate.
--
-- benchmark cells gain the cache quad (mirroring the agent_runs columns:
-- NOT NULL DEFAULT 0 with cache_breakdown_calls as the coverage denominator,
-- so "provider reports nothing" reads as n/a, never 0%) plus a frozen
-- estimated cost and its pricing provenance, so scorecards can price runs;
-- runs gain a harness-snapshot FK (the effective loop config each run
-- executed under) so an ablation can prove which lever differed;
-- benchmark_runs gain ablation group + arm labels so arms of one experiment
-- pair up for delta statistics.
--
-- Non-destructive: additive columns (constant defaults / NULL) and one new
-- table. Existing rows read as cache-unknown (0 calls) and unpriced (NULL).

CREATE TABLE IF NOT EXISTS harness_snapshots (
    snapshot_id INTEGER PRIMARY KEY,
    config_hash TEXT NOT NULL UNIQUE,
    config_json TEXT NOT NULL,
    oxagent_version TEXT NOT NULL,
    code_revision TEXT,
    created_at TEXT NOT NULL
);

ALTER TABLE benchmark_task_runs ADD COLUMN cached_input_tokens INTEGER NOT NULL DEFAULT 0 CHECK (cached_input_tokens >= 0);
ALTER TABLE benchmark_task_runs ADD COLUMN cache_write_tokens INTEGER NOT NULL DEFAULT 0 CHECK (cache_write_tokens >= 0);
ALTER TABLE benchmark_task_runs ADD COLUMN cache_miss_tokens INTEGER NOT NULL DEFAULT 0 CHECK (cache_miss_tokens >= 0);
ALTER TABLE benchmark_task_runs ADD COLUMN cache_breakdown_calls INTEGER NOT NULL DEFAULT 0 CHECK (cache_breakdown_calls >= 0);
ALTER TABLE benchmark_task_runs ADD COLUMN estimated_cost_usd REAL CHECK (estimated_cost_usd IS NULL OR estimated_cost_usd >= 0);
ALTER TABLE benchmark_task_runs ADD COLUMN pricing_revision TEXT;

ALTER TABLE agent_runs ADD COLUMN harness_snapshot_id INTEGER REFERENCES harness_snapshots(snapshot_id);

ALTER TABLE benchmark_runs ADD COLUMN ablation_group_id TEXT;
ALTER TABLE benchmark_runs ADD COLUMN arm_name TEXT;

CREATE INDEX IF NOT EXISTS idx_benchmark_runs_ablation_group
    ON benchmark_runs(ablation_group_id);
