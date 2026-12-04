-- Named SQL blocks for session goals (goal mode): the durable target row,
-- its append-only change log, completion-verifier verdicts, and the
-- retention prune for old event rows.
-- name: upsert_session_goal
INSERT INTO session_goals (
    session_id, objective, title, status, token_budget, tokens_used,
    time_used_seconds, iteration, last_run_id, last_run_status,
    last_accounted_run_id, consecutive_failures,
    consecutive_verifier_failures, consecutive_verdict_rejects,
    consecutive_window_cycles,
    paused_reason, paused_detail, paused_at,
    iteration_ceiling, resume_count, auto_resume_count, created_at, updated_at
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
          ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23)
ON CONFLICT(session_id) DO UPDATE SET
    objective = excluded.objective,
    title = excluded.title,
    status = excluded.status,
    token_budget = excluded.token_budget,
    tokens_used = excluded.tokens_used,
    time_used_seconds = excluded.time_used_seconds,
    iteration = excluded.iteration,
    last_run_id = excluded.last_run_id,
    last_run_status = excluded.last_run_status,
    last_accounted_run_id = excluded.last_accounted_run_id,
    consecutive_failures = excluded.consecutive_failures,
    consecutive_verifier_failures = excluded.consecutive_verifier_failures,
    consecutive_verdict_rejects = excluded.consecutive_verdict_rejects,
    consecutive_window_cycles = excluded.consecutive_window_cycles,
    paused_reason = excluded.paused_reason,
    paused_detail = excluded.paused_detail,
    paused_at = excluded.paused_at,
    iteration_ceiling = excluded.iteration_ceiling,
    resume_count = excluded.resume_count,
    auto_resume_count = excluded.auto_resume_count,
    updated_at = excluded.updated_at

-- name: get_session_goal
SELECT session_id, objective, title, status, token_budget, tokens_used,
       time_used_seconds, iteration, last_run_id, last_run_status,
       last_accounted_run_id, consecutive_failures,
       consecutive_verifier_failures, consecutive_verdict_rejects,
       consecutive_window_cycles,
       paused_reason, paused_detail, paused_at,
       iteration_ceiling, resume_count, auto_resume_count, created_at, updated_at
FROM session_goals
WHERE session_id = ?1

-- name: list_active_session_goals
SELECT session_id, objective, title, status, token_budget, tokens_used,
       time_used_seconds, iteration, last_run_id, last_run_status,
       last_accounted_run_id, consecutive_failures,
       consecutive_verifier_failures, consecutive_verdict_rejects,
       consecutive_window_cycles,
       paused_reason, paused_detail, paused_at,
       iteration_ceiling, resume_count, auto_resume_count, created_at, updated_at
FROM session_goals
WHERE status = 'active'

-- name: list_paused_failure_goals
-- The auto-resume sweep's worklist: goals parked by the failure threshold
-- (a roster-wide provider storm), still parked, oldest park first.
SELECT session_id, objective, title, status, token_budget, tokens_used,
       time_used_seconds, iteration, last_run_id, last_run_status,
       last_accounted_run_id, consecutive_failures,
       consecutive_verifier_failures, consecutive_verdict_rejects,
       consecutive_window_cycles,
       paused_reason, paused_detail, paused_at,
       iteration_ceiling, resume_count, auto_resume_count, created_at, updated_at
FROM session_goals
WHERE status = 'paused' AND paused_reason = 'failure_threshold'
ORDER BY paused_at ASC

-- name: delete_session_goal
DELETE FROM session_goals WHERE session_id = ?1

-- name: insert_session_goal_event
INSERT INTO session_goal_events (session_id, kind, payload_json, created_at)
VALUES (?1, ?2, ?3, ?4)

-- name: list_session_goal_events
SELECT id, session_id, kind, payload_json, created_at
FROM session_goal_events
WHERE session_id = ?1
ORDER BY id DESC
LIMIT ?2

-- name: insert_session_goal_verification
INSERT INTO session_goal_verifications (
    id, session_id, iteration, run_id, passed, reason, next_action, source,
    created_at
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)

-- name: latest_session_goal_verification
SELECT id, session_id, iteration, run_id, passed, reason, next_action, source,
       created_at
FROM session_goal_verifications
WHERE session_id = ?1
ORDER BY created_at DESC, id DESC
LIMIT 1

-- name: session_goal_verification_for_run
SELECT id, session_id, iteration, run_id, passed, reason, next_action, source,
       created_at
FROM session_goal_verifications
WHERE session_id = ?1 AND run_id = ?2
ORDER BY created_at DESC, id DESC
LIMIT 1

-- name: clear_session_goal_verifications
DELETE FROM session_goal_verifications WHERE session_id = ?1

-- name: delete_goal_events_before
DELETE FROM session_goal_events WHERE created_at < ?1
