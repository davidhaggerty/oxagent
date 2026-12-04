-- v69 → v70: the verdict-reject streak (goal mode).
--
-- The failure auto-pause covers failed runs and no-progress claims, but a
-- *productive* run that the completion verifier rejects reset that streak on
-- every pass — a reject → relaunch → reject loop on a goal the environment
-- cannot satisfy burned tokens without bound when neither a token budget nor
-- an iteration ceiling was set (live: 3 rejects, 14.9M tokens). The verdict
-- reject now has its own counter and its own auto-pause.
--
-- Structural but data-preserving: the `paused_reason` CHECK must admit the
-- new `reject_streak` park code, and a column CHECK lives in the table body,
-- so session_goals is rebuilt (rename → create → INSERT INTO ... SELECT →
-- drop old) preserving every row. `apply_merge` wraps the swap in
-- `PRAGMA foreign_keys = OFF`. Nothing references session_goals, and the
-- table carries no secondary indexes.

ALTER TABLE session_goals RENAME TO session_goals_v69;

CREATE TABLE session_goals (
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
    consecutive_verifier_failures INTEGER NOT NULL DEFAULT 0 CHECK (consecutive_verifier_failures >= 0),
    consecutive_verdict_rejects INTEGER NOT NULL DEFAULT 0 CHECK (
                              consecutive_verdict_rejects >= 0),
    paused_reason         TEXT CHECK (
                              paused_reason IS NULL OR paused_reason IN (
                                  'operator', 'operator_stop', 'iteration_cap',
                                  'failure_threshold', 'verifier_unavailable',
                                  'reject_streak')),
    paused_detail         TEXT,
    paused_at             TEXT,
    iteration_ceiling     INTEGER CHECK (
                              iteration_ceiling IS NULL OR iteration_ceiling > 0),
    resume_count          INTEGER NOT NULL DEFAULT 0 CHECK (resume_count >= 0),
    created_at            TEXT NOT NULL,
    updated_at            TEXT NOT NULL
);

INSERT INTO session_goals (
    session_id, objective, title, status, token_budget, tokens_used,
    time_used_seconds, iteration, last_run_id, last_run_status,
    last_accounted_run_id, consecutive_failures, consecutive_verifier_failures,
    consecutive_verdict_rejects, paused_reason, paused_detail, paused_at,
    iteration_ceiling, resume_count, created_at, updated_at)
SELECT
    session_id, objective, title, status, token_budget, tokens_used,
    time_used_seconds, iteration, last_run_id, last_run_status,
    last_accounted_run_id, consecutive_failures, consecutive_verifier_failures,
    0, paused_reason, paused_detail, paused_at,
    iteration_ceiling, resume_count, created_at, updated_at
FROM session_goals_v69;

DROP TABLE session_goals_v69;
