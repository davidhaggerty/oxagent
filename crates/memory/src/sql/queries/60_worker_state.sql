-- Named SQL blocks for per-session work state: worker loop state, checklist,
-- inbox, guidance, and schedules.
-- name: list_work_session_ids
SELECT session_id FROM session_worker_state
UNION
SELECT session_id FROM checklist_items
UNION
SELECT session_id FROM inbox_items
UNION
SELECT session_id FROM scheduled_tasks
-- name: next_scheduled_run_after
SELECT MIN(next_run_at) FROM scheduled_tasks
WHERE enabled = 1 AND next_run_at IS NOT NULL AND next_run_at > ?1
-- name: insert_worker_state
INSERT INTO session_worker_state (
    session_id,
    goal,
    status,
    auto_run,
    run_requested,
    current_item_id,
    last_started_at,
    last_finished_at,
    last_error,
    paused
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
-- name: delete_worker_state
DELETE FROM session_worker_state WHERE session_id = ?1
-- name: delete_checklist_items
DELETE FROM checklist_items WHERE session_id = ?1
-- name: delete_inbox_items
DELETE FROM inbox_items WHERE session_id = ?1
-- name: delete_session_guidance
DELETE FROM session_guidance WHERE session_id = ?1
-- name: delete_scheduled_tasks
DELETE FROM scheduled_tasks WHERE session_id = ?1
-- name: read_worker_state
SELECT goal, status, auto_run, run_requested, current_item_id, last_started_at, last_finished_at, last_error, paused
FROM session_worker_state
WHERE session_id = ?1
-- name: read_checklist_items
SELECT id, title, details, guidance_ids_json, status, created_at, updated_at, outcome
FROM checklist_items
WHERE session_id = ?1
ORDER BY created_at, id
-- name: read_inbox_items
SELECT id, message, source, channel, status, attempts, last_attempt_at, created_at, processed_at
FROM inbox_items
WHERE session_id = ?1
ORDER BY created_at, id
-- name: read_session_guidance
SELECT id, name, guidance, tags_json, created_at, updated_at
FROM session_guidance
WHERE session_id = ?1
ORDER BY created_at, id
-- name: read_scheduled_tasks
SELECT id, title, prompt, schedule, delivery, guidance_ids_json, enabled, last_run_at, next_run_at, created_at, updated_at
FROM scheduled_tasks
WHERE session_id = ?1
ORDER BY created_at, id
-- name: insert_checklist_item
INSERT INTO checklist_items (
    id,
    session_id,
    title,
    details,
    guidance_ids_json,
    status,
    created_at,
    updated_at,
    outcome
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
-- name: insert_inbox_item
INSERT INTO inbox_items (
    id,
    session_id,
    message,
    source,
    channel,
    status,
    attempts,
    last_attempt_at,
    created_at,
    processed_at
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
-- name: insert_session_guidance
INSERT INTO session_guidance (
    id,
    session_id,
    name,
    guidance,
    tags_json,
    created_at,
    updated_at
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
-- name: insert_scheduled_task
INSERT INTO scheduled_tasks (
    id,
    session_id,
    title,
    prompt,
    schedule,
    delivery,
    guidance_ids_json,
    enabled,
    last_run_at,
    next_run_at,
    created_at,
    updated_at
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
-- name: pending_work_counts_all
-- One row per session that has any pending work, with the combined count of
-- pending checklist items (pending | in_progress) and pending inbox items.
-- Used by list views to derive pending_work_count for every session in a
-- single round-trip instead of one full work_state read per session.
SELECT session_id, SUM(n) AS pending_count FROM (
    SELECT session_id, COUNT(*) AS n
    FROM checklist_items
    WHERE status IN ('pending', 'in_progress')
    GROUP BY session_id
    UNION ALL
    SELECT session_id, COUNT(*) AS n
    FROM inbox_items
    WHERE status = 'pending'
    GROUP BY session_id
)
GROUP BY session_id
-- name: pending_work_counts_archive_view
-- `pending_work_counts_all` restricted to the archive slice the list view
-- serves (`?1` = 0 live / 1 archived) — the handler only reads counts for ids
-- that slice returned, so counts for the other slice are pure scan work.
SELECT session_id, SUM(n) AS pending_count FROM (
    SELECT session_id, COUNT(*) AS n
    FROM checklist_items
    WHERE status IN ('pending', 'in_progress')
    GROUP BY session_id
    UNION ALL
    SELECT session_id, COUNT(*) AS n
    FROM inbox_items
    WHERE status = 'pending'
    GROUP BY session_id
)
WHERE session_id IN (
    SELECT id FROM sessions WHERE hidden = 0 AND archived = ?1
)
GROUP BY session_id
-- name: reset_running_worker_state
-- Finalize session workers left `running`/`planning` by a gateway crash or
-- restart. The always-on worker tick loop skips sessions whose status is
-- `running`/`planning` (it assumes a process is driving them), and the
-- operator `POST /sessions/:id/run` action only un-blocks `blocked` — so a
-- worker wedged in a transient state by a crash would never resume without a
-- manual DB edit. Reset those to `idle` on startup so `run_requested`/`auto_run`
-- can drive them again. Mirrors `recover_interrupted_agent_runs`. Idempotent:
-- a second pass matches zero rows.
UPDATE session_worker_state
SET status = 'idle'
WHERE status IN ('running', 'planning')
