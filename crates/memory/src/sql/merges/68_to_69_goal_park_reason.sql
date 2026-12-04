-- v68 → v69: goal park reasons and operator completion.
--
-- A parked goal could not say why it was parked: the reason existed only as a
-- `session_goal_events` payload the card never reads, so the operator saw
-- "paused" with a Resume button that could not work (a cap-parked goal parks
-- again on the very next pass). The reason is now durable on the row.
--
-- `iteration_ceiling` is the per-goal continuation cap a resume grants
-- (`iteration + [goal] max_iterations`) — bumping the global config would
-- change every session, and resetting `iteration` would make the card's
-- history lie. `resume_count` survives the counter resets a resume grants, so
-- a goal that keeps parking stays visible.
--
-- `session_goal_verifications.source` separates a machine verdict from the
-- operator's acceptance (and the checklist path), so the card can render
-- "verified" vs "accepted by operator" instead of a stale failed verdict next
-- to a green status. Existing rows are machine verdicts by definition.
--
-- Additive only: every column is nullable or defaulted, so existing rows stay
-- readable and unchanged.

ALTER TABLE session_goals ADD COLUMN paused_reason TEXT CHECK (
    paused_reason IS NULL OR paused_reason IN (
        'operator', 'operator_stop', 'iteration_cap', 'failure_threshold',
        'verifier_unavailable'));

ALTER TABLE session_goals ADD COLUMN paused_detail TEXT;

ALTER TABLE session_goals ADD COLUMN paused_at TEXT;

ALTER TABLE session_goals ADD COLUMN iteration_ceiling INTEGER CHECK (
    iteration_ceiling IS NULL OR iteration_ceiling > 0);

ALTER TABLE session_goals ADD COLUMN resume_count INTEGER NOT NULL DEFAULT 0 CHECK (
    resume_count >= 0);

ALTER TABLE session_goal_verifications ADD COLUMN source TEXT NOT NULL DEFAULT 'verifier' CHECK (
    source IN ('verifier', 'operator', 'checklist'));
