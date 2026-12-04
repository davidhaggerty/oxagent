-- v55 → v56: agent_run_steps storage compaction.
--
-- agent_run_steps mirrored every LLM turn's full payloads (content, reasoning,
-- tool arguments, tool results) on top of the messages table, which already
-- persists the authoritative transcript — roughly a second full transcript per
-- session, and the second-largest table in long-lived databases. This migration
-- rewrites existing rows to the same compact shape the writer now stores:
-- content/reasoning keep a bounded head, oversized tool arguments and result
-- payloads are replaced with `{storage_elided: <original size>}` markers, and
-- result outputs keep a bounded head sized above the flight-receipt compaction
-- (4000 chars) so receipt backfill from run rows keeps its fidelity.
--
-- Every row is preserved; only the duplicated bytes are elided. Fresh
-- databases already receive the compacting writer, while existing v55 files
-- keep all rows and the identical table shape as they advance to v56.

ALTER TABLE agent_run_steps RENAME TO agent_run_steps_v55;
CREATE TABLE agent_run_steps (
    run_id TEXT NOT NULL,
    iteration INTEGER NOT NULL,
    llm_content TEXT NOT NULL,
    llm_reasoning TEXT,
    finish_reason TEXT,
    tool_calls_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(tool_calls_json)),
    tool_results_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(tool_results_json)),
    started_at TEXT NOT NULL,
    finished_at TEXT,
    prompt_tokens INTEGER NOT NULL DEFAULT 0 CHECK (prompt_tokens >= 0),
    completion_tokens INTEGER NOT NULL DEFAULT 0 CHECK (completion_tokens >= 0),
    total_tokens INTEGER NOT NULL DEFAULT 0 CHECK (total_tokens >= 0),
    reasoning_tokens INTEGER CHECK (reasoning_tokens IS NULL OR reasoning_tokens >= 0),
    reasoning_tokens_estimate INTEGER CHECK (reasoning_tokens_estimate IS NULL OR reasoning_tokens_estimate >= 0),
    usage_source TEXT NOT NULL DEFAULT 'unknown' CHECK (usage_source IN ('provider_reported', 'provider_components', 'unknown')),
    provider_attempts INTEGER CHECK (provider_attempts IS NULL OR provider_attempts >= 0),
    PRIMARY KEY (run_id, iteration),
    FOREIGN KEY (run_id) REFERENCES agent_runs(run_id) ON DELETE CASCADE
);
INSERT INTO agent_run_steps (
    run_id, iteration, llm_content, llm_reasoning, finish_reason,
    tool_calls_json, tool_results_json, started_at, finished_at,
    prompt_tokens, completion_tokens, total_tokens,
    reasoning_tokens, reasoning_tokens_estimate, usage_source, provider_attempts
)
SELECT
    run_id,
    iteration,
    CASE
        WHEN length(llm_content) > 2000
        THEN substr(llm_content, 1, 2000) || ' …[storage-elided]'
        ELSE llm_content
    END,
    CASE
        WHEN llm_reasoning IS NOT NULL AND length(llm_reasoning) > 2000
        THEN substr(llm_reasoning, 1, 2000) || ' …[storage-elided]'
        ELSE llm_reasoning
    END,
    finish_reason,
    CASE
        WHEN json_array_length(tool_calls_json) = 0 THEN '[]'
        ELSE (
            SELECT json_group_array(
                json_object(
                    'id', json_extract(j.value, '$.id'),
                    'name', json_extract(j.value, '$.name'),
                    'arguments', CASE
                        WHEN length(COALESCE(json(json_extract(j.value, '$.arguments')), '')) > 400
                        THEN json_object('storage_elided', length(COALESCE(json(json_extract(j.value, '$.arguments')), '')))
                        ELSE json(json_extract(j.value, '$.arguments'))
                    END
                )
            )
            FROM json_each(tool_calls_json) AS j
        )
    END,
    CASE
        WHEN json_array_length(tool_results_json) = 0 THEN '[]'
        ELSE (
            SELECT json_group_array(
                json_object(
                    'tool_name', json_extract(j.value, '$.tool_name'),
                    'output', CASE
                        WHEN length(COALESCE(json_extract(j.value, '$.output'), '')) > 4200
                        THEN substr(json_extract(j.value, '$.output'), 1, 4200) || ' …[storage-elided]'
                        ELSE json_extract(j.value, '$.output')
                    END,
                    'error', json_extract(j.value, '$.error'),
                    'data', CASE
                        WHEN length(COALESCE(json(json_extract(j.value, '$.data')), '')) > 4096
                        THEN json_object('storage_elided', length(COALESCE(json(json_extract(j.value, '$.data')), '')))
                        ELSE json(json_extract(j.value, '$.data'))
                    END
                )
            )
            FROM json_each(tool_results_json) AS j
        )
    END,
    started_at,
    finished_at,
    prompt_tokens,
    completion_tokens,
    total_tokens,
    reasoning_tokens,
    reasoning_tokens_estimate,
    usage_source,
    provider_attempts
FROM agent_run_steps_v55;
DROP TABLE agent_run_steps_v55;
