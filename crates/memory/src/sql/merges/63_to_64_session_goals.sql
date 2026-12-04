-- v63 → v64: session goals (goal mode).
--
-- Three new session-scoped tables, all non-destructive:
--   session_goals             one durable target per session (objective,
--                             lifecycle status, optional token budget, usage
--                             counters, continuation iteration, run
--                             watermarks)
--   session_goal_events       append-only change log (set / status_updated /
--                             cleared / usage_accounted / run_started /
--                             run_finished / verification / auto_paused)
--   session_goal_verifications completion-verifier verdicts
--
-- Existing pinned goals carry no rows here; the goal service lazily seeds a
-- row the first time a session with a locked `oxagent.objective` touches the
-- goal surface (no data migration needed). Cascade on session delete.

CREATE TABLE IF NOT EXISTS session_goals (
    session_id            TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
    objective             TEXT NOT NULL,
    title                 TEXT,
    status                TEXT NOT NULL DEFAULT 'active' CHECK (
                              status IN ('active', 'paused', 'budget_limited', 'complete')),
    token_budget          INTEGER,
    tokens_used           INTEGER NOT NULL DEFAULT 0 CHECK (tokens_used >= 0),
    time_used_seconds     INTEGER NOT NULL DEFAULT 0 CHECK (time_used_seconds >= 0),
    iteration             INTEGER NOT NULL DEFAULT 0 CHECK (iteration >= 0),
    last_run_id           TEXT,
    last_run_status       TEXT,
    last_accounted_run_id TEXT,
    consecutive_failures  INTEGER NOT NULL DEFAULT 0 CHECK (consecutive_failures >= 0),
    created_at            TEXT NOT NULL,
    updated_at            TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS session_goal_events (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id   TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    kind         TEXT NOT NULL,
    payload_json TEXT NOT NULL DEFAULT '{}',
    created_at   TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_session_goal_events_session
    ON session_goal_events(session_id, id);

CREATE TABLE IF NOT EXISTS session_goal_verifications (
    id          TEXT PRIMARY KEY,
    session_id  TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    iteration   INTEGER NOT NULL CHECK (iteration >= 0),
    run_id      TEXT,
    passed      INTEGER NOT NULL CHECK (passed IN (0, 1)),
    reason      TEXT NOT NULL,
    next_action TEXT,
    created_at  TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_session_goal_verifications_session
    ON session_goal_verifications(session_id, created_at, id);
