CREATE TABLE IF NOT EXISTS swarm_wave_notes (
            id         INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
            wave       INTEGER NOT NULL,
            seq        INTEGER NOT NULL,
            author     TEXT NOT NULL,
            message    TEXT NOT NULL,
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_swarm_wave_notes_session
            ON swarm_wave_notes(session_id, wave, seq);
