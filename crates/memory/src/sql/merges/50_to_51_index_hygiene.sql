-- v50 → v51: index hygiene (the follow-up SQLite audit; index-only, no data
-- touched — every statement is IF EXISTS / IF NOT EXISTS so the merge replays
-- idempotently on partially-diverged shapes, e.g. a fresh-schema test database
-- that already carries the v51 index set).
--
-- 1. agent_run_events(session_id): the delete-path gap. Deleting a session
--    cascades `DELETE FROM agent_run_events WHERE session_id = ?`, and events
--    are the highest-volume audit table. Before this index that cascade was a
--    full events SCAN per deleted session — the ONLY unindexed cascade among
--    the session-rooted tables — so `clear_sessions` (every session) and the
--    benchmark hidden-session purge were O(sessions × all events). Reads keep
--    using idx_agent_run_events_run_created; no reader filters events by
--    session, so the new index is a single minimal column (cheapest write cost
--    on the insert-heaviest table).
-- 2. DROP idx_message_feedback_session: a pure duplicate of the
--    message_feedback PK's leading column (session_id). Every session-scoped
--    read and cascade was already served by the PK; the extra index only
--    doubled the write cost per feedback row.
-- 3. scheduled_tasks / session_guidance / session_feedback: the per-session
--    listing indexes move to the checklist/inbox family shape
--    (session_id, created_at, id), which is what the read queries actually
--    order by (`read_scheduled_tasks`, `read_session_guidance`,
--    `read_session_feedback`) — each was paying a TEMP B-TREE sort per read.
--    idx_scheduled_tasks_session_next_run paired session_id with next_run_at,
--    a combination no query uses (the scheduler's due-task scan is unfiltered
--    by session and served by idx_scheduled_tasks_enabled_next_run).
DROP INDEX IF EXISTS idx_message_feedback_session;
DROP INDEX IF EXISTS idx_scheduled_tasks_session_next_run;
DROP INDEX IF EXISTS idx_session_guidance_session_id;
DROP INDEX IF EXISTS idx_session_feedback_session;
CREATE INDEX IF NOT EXISTS idx_agent_run_events_session
    ON agent_run_events(session_id);
CREATE INDEX IF NOT EXISTS idx_scheduled_tasks_session_created_at
    ON scheduled_tasks(session_id, created_at, id);
CREATE INDEX IF NOT EXISTS idx_session_guidance_session_created_at
    ON session_guidance(session_id, created_at, id);
CREATE INDEX IF NOT EXISTS idx_session_feedback_session_created_at
    ON session_feedback(session_id, created_at, id);
