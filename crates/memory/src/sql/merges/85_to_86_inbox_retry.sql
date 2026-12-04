-- v86: a queued inbox message carries its launch attempts and the time of the
-- last one, and may be parked `failed` when its retry budget is spent. The
-- drain retries a message whose run died of a transient failure, so an item
-- that failed is distinguishable from one that never ran — and a spent budget
-- must leave `pending` (which holds the session's goal loop) while still
-- reading as "not run", which `processed` would falsify.
-- The status CHECK lives in the table definition, so this is a
-- rename → create → copy → drop rebuild; the index is recreated after the old
-- table goes, since the renamed table keeps the index name.
ALTER TABLE inbox_items RENAME TO inbox_items_v85;
CREATE TABLE inbox_items (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    message TEXT NOT NULL,
    source TEXT,
    channel TEXT,
    status TEXT NOT NULL CHECK (status IN ('pending', 'processed', 'failed')),
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    last_attempt_at TEXT,
    created_at TEXT NOT NULL,
    processed_at TEXT
);
INSERT INTO inbox_items (
    id, session_id, message, source, channel, status, attempts,
    last_attempt_at, created_at, processed_at
)
SELECT id, session_id, message, source, channel, status, 0, NULL, created_at,
       processed_at
FROM inbox_items_v85;
DROP TABLE inbox_items_v85;
CREATE INDEX IF NOT EXISTS idx_inbox_items_session_created_at
    ON inbox_items(session_id, created_at, id);
