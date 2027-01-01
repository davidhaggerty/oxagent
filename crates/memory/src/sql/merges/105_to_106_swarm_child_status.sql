-- v105 → v106: a child's terminal status is the phase the orchestrator
-- reported, and two of those — `max_iterations` (out of turns) and
-- `cancelled` (stopped through its own token) — were never in the CHECK. The
-- runtime sink maps them straight from `SwarmPhase`, so the terminal persist
-- failed the constraint and the row stayed `started`; the desktop card, the
-- wave counter, and the delegated-run settle all read that row and kept
-- showing a finished child as working.
--
-- The status CHECK lives in the table definition, so this is a
-- rename → create → copy → drop rebuild; the table carries no secondary index
-- (only its composite primary key), so nothing else needs re-creating. Every
-- existing row is copied verbatim.
ALTER TABLE swarm_children RENAME TO swarm_children_v105;
CREATE TABLE IF NOT EXISTS swarm_children (
    run_id TEXT NOT NULL REFERENCES swarm_runs(run_id) ON DELETE CASCADE,
    child_session_id TEXT NOT NULL,
    wave_index INTEGER NOT NULL DEFAULT 1,
    child_index INTEGER NOT NULL,
    specialist TEXT NOT NULL DEFAULT '',
    task TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'started'
        CHECK (status IN ('started', 'completed', 'failed', 'max_iterations', 'cancelled')),
    artifact_ref TEXT,
    artifact_commit TEXT,
    integration_state TEXT NOT NULL DEFAULT 'pending_review'
        CHECK (integration_state IN ('no_changes', 'pending_review', 'applied', 'conflict', 'discarded')),
    tool_timeline_json TEXT
        CHECK (tool_timeline_json IS NULL OR json_valid(tool_timeline_json)),
    pending_approval_json TEXT
        CHECK (pending_approval_json IS NULL OR json_valid(pending_approval_json)),
    steps INTEGER CHECK (steps IS NULL OR steps >= 0),
    PRIMARY KEY (run_id, child_index)
);
INSERT INTO swarm_children (
    run_id, child_session_id, wave_index, child_index, specialist, task, status,
    artifact_ref, artifact_commit, integration_state, tool_timeline_json,
    pending_approval_json, steps
)
SELECT run_id, child_session_id, wave_index, child_index, specialist, task, status,
       artifact_ref, artifact_commit, integration_state, tool_timeline_json,
       pending_approval_json, steps
FROM swarm_children_v105;
DROP TABLE swarm_children_v105;
