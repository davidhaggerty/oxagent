-- Named SQL blocks for the operator usage-stats rollup: all-time (or
-- windowed) token/cache spend per (model, UTC day) over both surfaces —
-- interactive agent runs and benchmark task cells. Pure read-path GROUP BY;
-- no new data. The reductions in runtime::usage_stats consume these rows.

-- name: usage_by_provider_profile
-- One row per (serving profile, model) over the same terminal interactive-run
-- population as usage_interactive_by_model_day, joined to the profile's
-- connection so the caller can attribute spend to the ENDPOINT that served it
-- (the resolved base_url's host) instead of to the model string — a model
-- alias never decides the provider. A profile deleted after the run leaves
-- NULL columns; the run still counts under its model and the caller labels
-- it "(profile removed)". Attribution follows the run's final serving profile
-- (selected_agent): turns a mid-run failover served earlier stay with the
-- run under the profile that finished it.
SELECT r.selected_agent AS profile_id,
       COALESCE(p.display_name, '') AS profile_name,
       NULLIF(COALESCE(NULLIF(p.base_url, ''), c.base_url), '') AS base_url,
       COALESCE(c.display_name, '') AS connection_name,
       r.model AS model,
       COUNT(*) AS runs,
       SUM(r.status IN ('completed', 'succeeded')) AS completed_runs,
       SUM(COALESCE(r.provider_attempts, 0)) AS attempts,
       SUM(r.provider_attempts IS NOT NULL) AS attempts_reported_runs,
       SUM(r.prompt_tokens) AS prompt_tokens,
       SUM(r.completion_tokens) AS completion_tokens,
       SUM(r.total_tokens) AS total_tokens,
       SUM(r.cached_input_tokens) AS cached_input_tokens,
       SUM(r.cache_breakdown_calls) AS cache_breakdown_calls
FROM agent_runs r
LEFT JOIN provider_profiles p ON p.id = r.selected_agent
LEFT JOIN provider_connections c ON c.id = p.connection_id
WHERE r.status NOT IN ('running', 'blocked')
  AND (r.channel IS NULL OR r.channel != 'benchmark')
  AND (?1 IS NULL OR date(r.started_at) >= ?1)
  AND (?2 IS NULL OR date(r.started_at) <= ?2)
GROUP BY r.selected_agent, p.id, r.model

-- name: usage_step_series
-- Per-step usage over the same population — one row per counted model turn
-- (`usage_counted`: a step whose provider never reported usage is excluded) —
-- as epoch seconds for the caller's rolling-window peaks. A timestamp SQLite
-- cannot parse yields NULL and is skipped by the caller.
SELECT CAST(strftime('%s', s.started_at) AS INTEGER) AS epoch,
       s.prompt_tokens AS prompt_tokens,
       s.completion_tokens AS completion_tokens,
       s.total_tokens AS total_tokens
FROM agent_run_steps s
JOIN agent_runs r ON r.run_id = s.run_id
WHERE s.usage_source != 'unknown'
  AND r.status NOT IN ('running', 'blocked')
  AND (r.channel IS NULL OR r.channel != 'benchmark')
  AND (?1 IS NULL OR date(r.started_at) >= ?1)
  AND (?2 IS NULL OR date(r.started_at) <= ?2)

-- name: usage_interactive_by_model_day
-- One row per (model, UTC day) over TERMINAL interactive agent runs. The
-- benchmark bookkeeping sessions carry channel 'benchmark' and are excluded
-- here — their spend is the benchmark surface's rows, never the operator's
-- interactive bill. Failed/interrupted runs count (tokens were really
-- burned); the companion usage_interactive_by_status block discloses the
-- run composition so a total can't be misread as "successful spend".
-- date() accepts every stored timestamp shape (RFC3339 with T/+00:00 and the
-- legacy naive space form) and yields NULL for garbage, filtered below.
SELECT model,
       date(started_at) AS day,
       COUNT(*) AS runs,
       SUM(prompt_tokens) AS prompt_tokens,
       SUM(completion_tokens) AS completion_tokens,
       SUM(total_tokens) AS total_tokens,
       SUM(cached_input_tokens) AS cached_input_tokens,
       SUM(cache_write_tokens) AS cache_write_tokens,
       SUM(cache_miss_tokens) AS cache_miss_tokens,
       SUM(cache_breakdown_calls) AS cache_breakdown_calls
FROM agent_runs
WHERE status NOT IN ('running', 'blocked')
  AND (channel IS NULL OR channel != 'benchmark')
  AND (?1 IS NULL OR date(started_at) >= ?1)
  AND (?2 IS NULL OR date(started_at) <= ?2)
GROUP BY model, date(started_at)
HAVING day IS NOT NULL

-- name: usage_interactive_by_status
-- Terminal-run counts by status over the same population as
-- usage_interactive_by_model_day (same filters), so surfaces can show what
-- share of the token total came from failed/interrupted runs.
SELECT status, COUNT(*) AS runs
FROM agent_runs
WHERE status NOT IN ('running', 'blocked')
  AND (channel IS NULL OR channel != 'benchmark')
  AND (?1 IS NULL OR date(started_at) >= ?1)
  AND (?2 IS NULL OR date(started_at) <= ?2)
GROUP BY status

-- name: usage_benchmark_by_model_day
-- One row per (model, UTC day) over the TERMINAL benchmark surface's task
-- cells. The model key is the cell's actual `model` column — the same key
-- the benchmark-analytics leaderboard aggregates (which skips empty labels),
-- so the two surfaces can't disagree about who spent the tokens. Cells carry
-- no cache accounting (provider breakdowns never persisted per cell), so
-- every cache field on the benchmark surface is an honest zero.
SELECT tr.model,
       date(r.started_at) AS day,
       COUNT(*) AS cells,
       SUM(tr.prompt_tokens) AS prompt_tokens,
       SUM(tr.completion_tokens) AS completion_tokens,
       SUM(tr.total_tokens) AS total_tokens
FROM benchmark_task_runs tr
JOIN benchmark_runs r ON r.run_id = tr.run_id
WHERE r.status IN ('complete', 'partial', 'failed', 'cancelled')
  AND tr.model IS NOT NULL AND tr.model != ''
  AND (?1 IS NULL OR date(r.started_at) >= ?1)
  AND (?2 IS NULL OR date(r.started_at) <= ?2)
GROUP BY tr.model, date(r.started_at)
HAVING day IS NOT NULL

-- name: usage_benchmark_recent_runs
-- The most recent TERMINAL benchmark runs' own spend, so the benchmark
-- spend surface answers "which run spent it", not just which model. One row
-- per run that has task cells (a run without cells spent nothing and does
-- not list). `label` is the operator's own name (NULL = unlabeled — the
-- client falls back to the raw run id); `benchmark_name` comes from the
-- definitions table and is NULL when the definition has been deleted.
-- `cost_usd` sums the cells' stored cost estimates and is NULL when nothing
-- on the run resolved a price. Terminal recency (finished_at, else
-- updated_at) orders the list.
SELECT r.run_id, r.label, r.benchmark_id, b.name AS benchmark_name,
       COUNT(tr.task_run_id) AS cells,
       COALESCE(SUM(tr.prompt_tokens), 0) AS prompt_tokens,
       COALESCE(SUM(tr.completion_tokens), 0) AS completion_tokens,
       COALESCE(SUM(tr.total_tokens), 0) AS total_tokens,
       SUM(tr.estimated_cost_usd) AS cost_usd,
       MAX(COALESCE(r.finished_at, r.updated_at)) AS finished_at
FROM benchmark_runs r
LEFT JOIN benchmarks b ON b.benchmark_id = r.benchmark_id
JOIN benchmark_task_runs tr ON tr.run_id = r.run_id
WHERE r.status IN ('complete', 'partial', 'failed', 'cancelled')
  AND (?1 IS NULL OR date(r.started_at) >= ?1)
  AND (?2 IS NULL OR date(r.started_at) <= ?2)
GROUP BY r.run_id, r.label, r.benchmark_id, benchmark_name,
         COALESCE(r.finished_at, r.updated_at)
ORDER BY finished_at DESC
LIMIT 20
