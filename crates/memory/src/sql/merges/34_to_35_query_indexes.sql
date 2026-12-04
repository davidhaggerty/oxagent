-- v34 → v35: index the hot read paths and drop a redundant index.
--
-- 1. messages(session_id, id): the agent reads a session's history with
--    `ORDER BY id` (and `ORDER BY id DESC LIMIT n` for the recent tail and the
--    context-checkpoint delta) on every turn. The existing role-leading index
--    orders within-session by (role, id), so every read fell back to a TEMP
--    B-TREE sort of the whole session. This makes those reads an already-
--    ordered index range scan. Not a prefix of idx_messages_session_role_id.
-- 2. benchmark_runs(updated_at DESC, run_id): the analytics "all benchmarks"
--    list and the chat-side pivot browse runs with no benchmark_id filter.
--    Without this they SCAN + sort. run_id is the stable OFFSET tiebreaker.
-- 3. agent_runs(started_at DESC, run_id): the global all-runs list and flight
--    recorder browse runs across every session by recency. Same scan+sort fix.
-- 4. DROP idx_swarm_children_run: an exact duplicate of the swarm_children
--    PRIMARY KEY (run_id, child_index). SQLite already maintains that index;
--    the explicit copy only doubled the write cost per child row.
CREATE INDEX IF NOT EXISTS idx_messages_session_id
    ON messages(session_id, id);

CREATE INDEX IF NOT EXISTS idx_benchmark_runs_updated
    ON benchmark_runs(updated_at DESC, run_id);

CREATE INDEX IF NOT EXISTS idx_agent_runs_started
    ON agent_runs(started_at DESC, run_id);

DROP INDEX IF EXISTS idx_swarm_children_run;
