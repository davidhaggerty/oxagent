-- Named SQL blocks for swarm run + child persistence (schema v21).
-- One row per launched swarm run and one per spawned child session.

-- name: upsert_swarm_run
-- Insert or replace a swarm run row. Used at launch to stamp the run's
-- immutable launch fields (goal, worker_count, approval_policy, started_at).
-- Terminal status transitions use `update_swarm_run_status` instead, so launch
-- fields are never replayed from a (possibly evicted) in-memory handle and
-- the OR REPLACE delete-and-reinsert cascade on swarm_children is avoided.
INSERT OR REPLACE INTO swarm_runs
    (run_id, session_id, goal, status, worker_count, approval_policy, started_at, finished_at, result_json, error)
VALUES
    (:run_id, :session_id, :goal, :status, :worker_count, :approval_policy, :started_at, :finished_at, :result_json, :error)

-- name: update_swarm_run_status
-- Targeted status transition that touches only mutable columns. Preserves the
-- launch fields (goal/worker_count/approval_policy/started_at) regardless of
-- whether the in-memory handle is still present. Used by finalize_swarm_run.
UPDATE swarm_runs
SET status = :status, finished_at = :finished_at, result_json = :result_json, error = :error
WHERE run_id = :run_id

-- name: set_swarm_run_origin
-- Stamp who owns this row's terminal transition. Called once, right after the
-- orchestrator creates the row for a run that delegated without a launch — a
-- launch ceremony's own rows keep the `launch` default.
UPDATE swarm_runs SET origin = :origin WHERE run_id = :run_id

-- name: settle_delegated_swarm_run
-- Terminal settle for a row created by a delegating run (a chat turn's wave, a
-- benchmark cell): those rows have no other terminal writer. `origin =
-- 'delegated'` is the guard that keeps this off a launch row, whose
-- `finalize_swarm_run` owns `result_json` — this statement never touches that
-- column. Only rows still queued/running move, so a repeat is a no-op.
UPDATE swarm_runs
SET status = :status, finished_at = :finished_at, error = :error
WHERE run_id = :run_id AND origin = 'delegated' AND status IN ('queued', 'running')

-- name: get_swarm_run
-- Read a single swarm run by id.
SELECT * FROM swarm_runs WHERE run_id = :run_id

-- name: list_swarm_runs_for_session
-- List swarm runs for a session, most-recent first. Bounded by :limit.
-- Explicit columns exclude the potentially-large `result_json` (the list view
-- only renders summary fields — see session_api::list_swarm_runs).
SELECT run_id, session_id, goal, status, worker_count, approval_policy, origin, started_at, finished_at, error
FROM swarm_runs WHERE session_id = :session_id ORDER BY started_at DESC LIMIT :limit

-- name: list_recent_swarm_runs
-- Finished runs across every session, newest finish first, with result_json —
-- the Command Center's swarm-uptake trend section parses the terminal rollup
-- out of it. Terminal rows only: a queued/running row has no rollup yet.
SELECT run_id, session_id, goal, status, worker_count, approval_policy, origin, started_at, finished_at, error, result_json
FROM swarm_runs
WHERE finished_at IS NOT NULL AND finished_at >= :finished_after
ORDER BY finished_at DESC LIMIT :limit

-- name: list_active_swarm_runs
-- All non-terminal runs — used by startup recovery to mark them interrupted.
SELECT * FROM swarm_runs WHERE status IN ('queued', 'running')

-- name: upsert_swarm_child
-- Insert or update a child row within a run. (run_id, child_index) is the PK.
INSERT OR REPLACE INTO swarm_children
    (run_id, child_session_id, wave_index, child_index, specialist, task, status, artifact_ref, artifact_commit, integration_state, steps)
VALUES
    (:run_id, :child_session_id, :wave_index, :child_index, :specialist, :task, :status, :artifact_ref, :artifact_commit, :integration_state, :steps)

-- name: list_swarm_children
-- All children for a run, ordered by child_index.
SELECT * FROM swarm_children WHERE run_id = :run_id ORDER BY child_index ASC

-- name: update_swarm_child_activity
-- Persist per-child live activity (tool timeline + pending approval card) so
-- the desktop survives a reload mid-run. Both columns are nullable JSON; a NULL
-- argument clears the field (e.g. on approval_resolved).
UPDATE swarm_children
SET tool_timeline_json = :tool_timeline_json, pending_approval_json = :pending_approval_json
WHERE run_id = :run_id AND child_index = :child_index

-- name: update_swarm_child_integration_state
-- Flip a child's artifact integration state after an operator apply/conflict/
-- discard so the run snapshot (and the desktop wave grid) stops reading
-- pending_review for work that was already integrated.
UPDATE swarm_children
SET integration_state = :integration_state
WHERE run_id = :run_id AND child_index = :child_index

-- name: settle_swarm_children_for_run
-- Startup recovery's child half: a run this pass just marked interrupted can
-- no longer settle its own children, so every seat still `started` settles as
-- `failed` (the CHECK-constrained spelling of "never finished"). Only
-- `started` rows move, so a child that already reported its terminal status
-- keeps it. Without this the persisted wave grid kept rendering orphaned seats
-- as in-flight after the run itself read interrupted.
UPDATE swarm_children
SET status = 'failed'
WHERE run_id = :run_id AND status = 'started'

-- name: settle_swarm_child
-- Settle ONE orphaned seat on the READ path: the wave grid reconciles a
-- `started` row against the supervisor's live runs before serving, so a card
-- cannot outlive the child run behind it. Only `started` rows move — a seat
-- that reported its terminal status keeps it, and a genuinely live child (its
-- own run is in the registry) is never touched by this statement.
UPDATE swarm_children
SET status = :status
WHERE run_id = :run_id AND child_index = :child_index AND status = 'started'


-- name: delete_swarm_wave_notes
-- Clear one wave's durable notes so a re-drain (or idempotent replay of the
-- drain-time persist) replaces rather than appends. Scoped to session + wave.
DELETE FROM swarm_wave_notes WHERE session_id = :session_id AND wave = :wave

-- name: insert_swarm_wave_note
-- One durable wave note (a sibling broadcast or an operator steer), written
-- at wave drain from the in-memory board's final state.
INSERT INTO swarm_wave_notes (session_id, wave, seq, author, message, created_at)
VALUES (:session_id, :wave, :seq, :author, :message, :created_at)

-- name: list_swarm_wave_notes
-- Every durable wave note for a session, wave-major then post order — the
-- historical trail the board read serves when no wave is live.
SELECT wave, seq, author, message, created_at
FROM swarm_wave_notes
WHERE session_id = :session_id
ORDER BY wave, seq

-- name: prune_swarm_wave_notes
-- Keep the newest `keep` waves' notes for one session; older waves' notes are
-- deleted. A session's wave indices are unique and increasing, so the newest
-- are the largest (deterministic, no tiebreak needed). The subquery selects
-- DISTINCT waves (GROUP BY) — LIMIT counts ROWS, and a wave with N notes
-- would otherwise consume N rows of the keep window, collapsing it. Positional
-- ?N binds: the subquery repeats the session filter, and a repeated `:name` in
-- a nested subquery binds unreliably (verified: the inner filter falls away).
-- Called at each wave's drain right after the persist, bounding the durable
-- trail (#758) with the same shape as the flight-receipt retention family.
DELETE FROM swarm_wave_notes
WHERE session_id = ?1
  AND wave NOT IN (
      SELECT wave FROM swarm_wave_notes
      WHERE session_id = ?1
      GROUP BY wave
      ORDER BY wave DESC
      LIMIT ?2
  )
