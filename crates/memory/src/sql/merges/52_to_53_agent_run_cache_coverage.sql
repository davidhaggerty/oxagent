-- v52 databases cannot distinguish "the provider reports no cache breakdown"
-- from "the provider reported a measured 0% hit rate": agent_runs carried only
-- cached/write totals (v41), so a provider that honestly reports zero cached
-- tokens and one that reports nothing both read as zero. Two additive columns
-- fix that: `cache_miss_tokens` (full-price input, accumulated only from calls
-- where a breakdown was reported — never estimated) and `cache_breakdown_calls`
-- (how many of the run's LLM iterations reported any breakdown at all — the
-- coverage signal the rate surfaces need to render "n/a" instead of 0%).
-- Forward repair migration: fresh databases receive both columns from
-- schema.sql, existing v52 files keep every row as they advance to v53.

ALTER TABLE agent_runs ADD COLUMN cache_miss_tokens INTEGER NOT NULL DEFAULT 0
  CHECK (cache_miss_tokens >= 0);
ALTER TABLE agent_runs ADD COLUMN cache_breakdown_calls INTEGER NOT NULL DEFAULT 0
  CHECK (cache_breakdown_calls >= 0);

-- Backfill coverage from the per-call usage events (same ground truth the
-- cached-token repair replays). Pre-observability events carry no cache keys
-- and current events carry them as JSON null when unreported — both extract
-- as SQL NULL, so neither counts as coverage.
UPDATE agent_runs
SET cache_breakdown_calls = (
    SELECT COUNT(*)
    FROM agent_run_events e
    WHERE e.run_id = agent_runs.run_id
      AND e.name = 'oxloop.usage.captured'
      AND (json_extract(e.payload_json, '$.cached_input_tokens') IS NOT NULL
           OR json_extract(e.payload_json, '$.cache_write_tokens') IS NOT NULL)
);

-- Best-effort historic miss: full-price input = prompt − cached. Exact for
-- OpenAI-compatible rows; Messages-wire rows predating the wire
-- normalization under-count (their persisted prompt_tokens excluded the
-- cache fields). Forward rows persist the exact per-call sums, so this
-- approximation ages out of the data.
UPDATE agent_runs
SET cache_miss_tokens = MAX(prompt_tokens - cached_input_tokens, 0)
WHERE cache_breakdown_calls > 0;
