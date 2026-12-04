-- v97 → v98: drop the single-column parent-session index. v90's wider
-- (parent_session_id, created_at, id) index serves every parent_session_id
-- lookup — seek, ordered, covering (the planner chose it over the narrow
-- prefix even before this drop, and the FK child-side lookup seeks it too) —
-- so the prefix was pure duplicate bytes per row. Index-only: no column or
-- row changes.
DROP INDEX IF EXISTS idx_sessions_parent_session_id;
