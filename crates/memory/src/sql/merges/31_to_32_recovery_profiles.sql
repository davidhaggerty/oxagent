CREATE TABLE IF NOT EXISTS recovery_profiles (
    id TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    routes_json TEXT NOT NULL CHECK (json_valid(routes_json)),
    source_path TEXT,
    built_in INTEGER NOT NULL DEFAULT 0 CHECK (built_in IN (0, 1)),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE TABLE IF NOT EXISTS recovery_settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    active_profile_id TEXT NOT NULL REFERENCES recovery_profiles(id),
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX IF NOT EXISTS idx_recovery_profiles_built_in
    ON recovery_profiles(built_in, display_name, id);
