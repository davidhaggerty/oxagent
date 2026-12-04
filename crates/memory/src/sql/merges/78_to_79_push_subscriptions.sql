-- v78 → v79: web-push subscription storage (ZCode phone-parity Phase 2).
-- Non-destructive: a new standalone table; existing rows are untouched.
CREATE TABLE IF NOT EXISTS push_subscriptions (
    endpoint     TEXT PRIMARY KEY,
    device_id    TEXT,
    p256dh       TEXT NOT NULL,
    auth         TEXT NOT NULL,
    user_agent   TEXT,
    created_at   TEXT NOT NULL,
    last_push_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_push_subscriptions_device
    ON push_subscriptions(device_id);
