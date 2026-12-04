-- Session-list slice reads stop scanning the recency index: the archive
-- views filter on the virtual hidden/archived columns then order by
-- updated_at DESC, id, and the child walk filters parent_session_id then
-- orders by created_at, id — each is now served by one seek. Additive: two
-- indexes, no column or row changes.
CREATE INDEX IF NOT EXISTS idx_sessions_slice_updated_id
    ON sessions(hidden, archived, updated_at DESC, id);
CREATE INDEX IF NOT EXISTS idx_sessions_parent_created_id
    ON sessions(parent_session_id, created_at, id);
