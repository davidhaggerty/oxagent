-- v36 → v37 (RELIABILITY-016/017): rebuild swarm_runs, router_runs, and
-- recovery_settings to add the session FK (ON DELETE CASCADE) and make the
-- active recovery profile nullable with ON DELETE SET NULL. Structural but
-- data-preserving: rename → create → INSERT INTO ... SELECT → drop old →
-- recreate indexes, preserving every row. `apply_merge` wraps the swap in
-- `PRAGMA foreign_keys = OFF` so the child references can dangle mid-swap.

DROP INDEX IF EXISTS idx_swarm_runs_session;
ALTER TABLE swarm_runs RENAME TO swarm_runs_v36;
CREATE TABLE swarm_runs (
    run_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    goal TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'queued'
        CHECK (status IN ('queued', 'running', 'completed', 'failed', 'cancelled', 'interrupted')),
    worker_count INTEGER NOT NULL DEFAULT 4,
    approval_policy TEXT NOT NULL DEFAULT 'workspace',
    started_at TEXT NOT NULL,
    finished_at TEXT,
    result_json TEXT CHECK (result_json IS NULL OR json_valid(result_json)),
    error TEXT
);
INSERT INTO swarm_runs (run_id, session_id, goal, status, worker_count, approval_policy, started_at, finished_at, result_json, error)
    SELECT run_id, session_id, goal, status, worker_count, approval_policy, started_at, finished_at, result_json, error FROM swarm_runs_v36;
DROP TABLE swarm_runs_v36;
CREATE INDEX IF NOT EXISTS idx_swarm_runs_session
    ON swarm_runs(session_id, started_at DESC);

-- The rename above rewrote swarm_children's FK to point at the temporary
-- swarm_runs_v36 name (SQLite rewrites referencing FKs on RENAME). Rebuild
-- it against the live swarm_runs so no dangling reference remains.
ALTER TABLE swarm_children RENAME TO swarm_children_v36;
CREATE TABLE swarm_children (
    run_id TEXT NOT NULL REFERENCES swarm_runs(run_id) ON DELETE CASCADE,
    child_session_id TEXT NOT NULL,
    wave_index INTEGER NOT NULL DEFAULT 1,
    child_index INTEGER NOT NULL,
    specialist TEXT NOT NULL DEFAULT '',
    task TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'started'
        CHECK (status IN ('started', 'completed', 'failed')),
    artifact_ref TEXT,
    artifact_commit TEXT,
    integration_state TEXT NOT NULL DEFAULT 'pending_review'
        CHECK (integration_state IN ('no_changes', 'pending_review', 'applied', 'conflict', 'discarded')),
    tool_timeline_json TEXT
        CHECK (tool_timeline_json IS NULL OR json_valid(tool_timeline_json)),
    pending_approval_json TEXT
        CHECK (pending_approval_json IS NULL OR json_valid(pending_approval_json)),
    PRIMARY KEY (run_id, child_index)
);
INSERT INTO swarm_children (run_id, child_session_id, wave_index, child_index, specialist, task, status, artifact_ref, artifact_commit, integration_state, tool_timeline_json, pending_approval_json)
    SELECT run_id, child_session_id, wave_index, child_index, specialist, task, status, artifact_ref, artifact_commit, integration_state, tool_timeline_json, pending_approval_json FROM swarm_children_v36;
DROP TABLE swarm_children_v36;

DROP INDEX IF EXISTS idx_router_runs_session;
ALTER TABLE router_runs RENAME TO router_runs_v36;
CREATE TABLE router_runs (
    run_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    message_excerpt TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'running'
        CHECK (status IN ('running', 'completed', 'failed', 'cancelled', 'interrupted')),
    chosen_agent TEXT,
    chosen_role TEXT,
    strategy TEXT,
    confidence REAL,
    rationale TEXT,
    router_tokens INTEGER,
    router_latency_ms INTEGER,
    run_tokens INTEGER,
    run_latency_ms INTEGER,
    error TEXT,
    created_at TEXT NOT NULL,
    finished_at TEXT
);
INSERT INTO router_runs (run_id, session_id, message_excerpt, status, chosen_agent, chosen_role, strategy, confidence, rationale, router_tokens, router_latency_ms, run_tokens, run_latency_ms, error, created_at, finished_at)
    SELECT run_id, session_id, message_excerpt, status, chosen_agent, chosen_role, strategy, confidence, rationale, router_tokens, router_latency_ms, run_tokens, run_latency_ms, error, created_at, finished_at FROM router_runs_v36;
DROP TABLE router_runs_v36;
CREATE INDEX IF NOT EXISTS idx_router_runs_session
    ON router_runs(session_id, created_at DESC);

ALTER TABLE recovery_settings RENAME TO recovery_settings_v36;
CREATE TABLE recovery_settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    active_profile_id TEXT REFERENCES recovery_profiles(id) ON DELETE SET NULL,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
INSERT INTO recovery_settings (id, active_profile_id, updated_at)
    SELECT id, active_profile_id, updated_at FROM recovery_settings_v36;
DROP TABLE recovery_settings_v36;
