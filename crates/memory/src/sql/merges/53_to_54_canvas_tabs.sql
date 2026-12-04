-- v53 → v54: Canvas panel tabs. One durable row per Canvas surface (a
-- loopback browser view, a generated HTML doc, a markdown/image/pdf/file
-- artifact) so tabs survive restarts and a late-joining client re-lists them
-- from the snapshot route instead of scraping the transcript. Cascade on
-- session delete; retention (the per-session tab cap) is enforced in the
-- service, not SQL. Non-destructive: a fresh CREATE TABLE IF NOT EXISTS, so
-- a database that already ran the fresh-schema path is unaffected.
CREATE TABLE IF NOT EXISTS canvas_tabs (
    id           TEXT PRIMARY KEY,
    session_id   TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    kind         TEXT NOT NULL,
    title        TEXT NOT NULL,
    url          TEXT,
    content_path TEXT,
    source       TEXT NOT NULL DEFAULT 'agent',
    created_at   TEXT NOT NULL,
    updated_at   TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_canvas_tabs_session_created
    ON canvas_tabs(session_id, created_at, id);
