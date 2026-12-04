CREATE TABLE IF NOT EXISTS context_checkpoints (
    checkpoint_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    source_message_count INTEGER NOT NULL CHECK (source_message_count >= 0),
    summary TEXT NOT NULL,
    retained_tail_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(retained_tail_json)),
    details_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(details_json)),
    tokens_before INTEGER NOT NULL DEFAULT 0 CHECK (tokens_before >= 0),
    model_context_window INTEGER NOT NULL DEFAULT 0 CHECK (model_context_window >= 0),
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_context_checkpoints_session_created
    ON context_checkpoints(session_id, created_at DESC, checkpoint_id DESC);
