-- v26 databases that passed through the v24 agent_runs table rebuild can
-- retain child-table foreign keys pointing at the temporary agent_runs_v24
-- name. Rebuild those four audit tables against the live agent_runs table.
-- This is intentionally a forward repair migration: fresh databases already
-- receive the correct definitions from schema.sql, while existing v26 files
-- keep all rows and indexes as they advance to v27.

DROP INDEX IF EXISTS idx_agent_run_steps_run_id;
ALTER TABLE agent_run_steps RENAME TO agent_run_steps_v26;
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
    PRIMARY KEY (run_id, iteration),
    FOREIGN KEY (run_id) REFERENCES agent_runs(run_id) ON DELETE CASCADE
);
INSERT INTO agent_run_steps (
    run_id, iteration, llm_content, llm_reasoning, finish_reason,
    tool_calls_json, tool_results_json, started_at, finished_at,
    prompt_tokens, completion_tokens, total_tokens
)
SELECT run_id, iteration, llm_content, llm_reasoning, finish_reason,
       tool_calls_json, tool_results_json, started_at, finished_at,
       prompt_tokens, completion_tokens, total_tokens
FROM agent_run_steps_v26;
DROP TABLE agent_run_steps_v26;

DROP INDEX IF EXISTS idx_agent_summaries_session_created;
DROP INDEX IF EXISTS idx_agent_summaries_run_id;
ALTER TABLE agent_compressed_summaries RENAME TO agent_compressed_summaries_v26;
CREATE TABLE agent_compressed_summaries (
    summary_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    run_id TEXT REFERENCES agent_runs(run_id) ON DELETE SET NULL,
    original_message_count INTEGER NOT NULL CHECK (original_message_count >= 0),
    protected_message_count INTEGER NOT NULL CHECK (protected_message_count >= 0),
    summary TEXT NOT NULL,
    created_at TEXT NOT NULL
);
INSERT INTO agent_compressed_summaries (
    summary_id, session_id, run_id, original_message_count,
    protected_message_count, summary, created_at
)
SELECT summary_id, session_id, run_id, original_message_count,
       protected_message_count, summary, created_at
FROM agent_compressed_summaries_v26;
DROP TABLE agent_compressed_summaries_v26;
CREATE INDEX IF NOT EXISTS idx_agent_summaries_session_created
    ON agent_compressed_summaries(session_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_agent_summaries_run_id
    ON agent_compressed_summaries(run_id);

DROP INDEX IF EXISTS idx_agent_run_events_run_created;
ALTER TABLE agent_run_events RENAME TO agent_run_events_v26;
CREATE TABLE agent_run_events (
    event_id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES agent_runs(run_id) ON DELETE CASCADE,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    iteration INTEGER,
    message TEXT NOT NULL,
    payload_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(payload_json)),
    created_at TEXT NOT NULL
);
INSERT INTO agent_run_events (
    event_id, run_id, session_id, name, iteration, message, payload_json, created_at
)
SELECT event_id, run_id, session_id, name, iteration, message, payload_json, created_at
FROM agent_run_events_v26;
DROP TABLE agent_run_events_v26;
CREATE INDEX IF NOT EXISTS idx_agent_run_events_run_created
    ON agent_run_events(run_id, created_at);

DROP INDEX IF EXISTS idx_agent_command_approvals_session_status;
DROP INDEX IF EXISTS idx_agent_command_approvals_run_id;
ALTER TABLE agent_command_approvals RENAME TO agent_command_approvals_v26;
CREATE TABLE agent_command_approvals (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    run_id TEXT NOT NULL REFERENCES agent_runs(run_id) ON DELETE CASCADE,
    tool_call_id TEXT NOT NULL,
    tool_name TEXT NOT NULL,
    command TEXT NOT NULL,
    reason TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('pending', 'approved', 'denied', 'timed_out')),
    requested_at TEXT NOT NULL,
    resolved_at TEXT,
    resolved_by TEXT
);
INSERT INTO agent_command_approvals (
    id, session_id, run_id, tool_call_id, tool_name, command, reason,
    status, requested_at, resolved_at, resolved_by
)
SELECT id, session_id, run_id, tool_call_id, tool_name, command, reason,
       status, requested_at, resolved_at, resolved_by
FROM agent_command_approvals_v26;
DROP TABLE agent_command_approvals_v26;
CREATE INDEX IF NOT EXISTS idx_agent_command_approvals_session_status
    ON agent_command_approvals(session_id, status, requested_at DESC);
CREATE INDEX IF NOT EXISTS idx_agent_command_approvals_run_id
    ON agent_command_approvals(run_id);
