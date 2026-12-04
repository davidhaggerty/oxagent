CREATE TABLE IF NOT EXISTS message_feedback (
            session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
            message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
            rating     TEXT NOT NULL CHECK (rating IN ('positive','negative')),
            note       TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            PRIMARY KEY (session_id, message_id)
        );
        CREATE INDEX IF NOT EXISTS idx_message_feedback_session
            ON message_feedback(session_id);
