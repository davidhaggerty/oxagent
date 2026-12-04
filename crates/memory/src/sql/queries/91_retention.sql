-- Age-based retention sweeps (`[memory.retention]`, runtime::retention).
-- Every cutoff is an RFC3339 timestamp compared with the table's established
-- string-ordering semantics (see terminal_benchmark_runs_before). Each scope
-- only ever touches the audit layer — the messages transcript is never
-- deleted by a retention sweep unless the operator explicitly opts archived
-- sessions into `archived_session_days`.

-- name: delete_agent_run_events_before
DELETE FROM agent_run_events
WHERE created_at < ?1

-- name: delete_agent_run_steps_before
DELETE FROM agent_run_steps
WHERE started_at < ?1

-- name: delete_flight_receipts_before
-- `updated_at` leads the predicate (v68) so `idx_agent_flight_receipts_updated`
-- serves the range; the COALESCE form was opaque to the planner and made every
-- sweep a full receipts scan. Semantics: a receipt is deleted once its last
-- write is older than the cutoff — `updated_at` is NOT NULL and is stamped on
-- every write, while `started_at` is nullable. The shift can only RETAIN rows
-- (a receipt started before the cutoff but touched after it now survives,
-- which is the intent of an age-based sweep).
DELETE FROM agent_flight_receipts
WHERE updated_at < ?1
  AND (started_at IS NULL OR started_at < ?1)

-- name: list_archived_session_ids_before
SELECT id FROM sessions
WHERE updated_at < ?1
  AND json_extract(metadata_json, '$."oxagent.archived"') IS NOT NULL
LIMIT ?2

-- name: count_oldest_run_event
SELECT created_at FROM agent_run_events
ORDER BY created_at
LIMIT 1
