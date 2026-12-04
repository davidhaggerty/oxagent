-- v72 → v73: the paired-devices registry.
-- Non-destructive: a new standalone table; existing rows are untouched.
CREATE TABLE IF NOT EXISTS devices (
    device_id    TEXT PRIMARY KEY,
    name         TEXT NOT NULL,
    token_hash   TEXT NOT NULL UNIQUE,
    created_at   TEXT NOT NULL,
    last_seen_at TEXT,
    last_ip      TEXT,
    revoked_at   TEXT
);
