-- v76 → v77: event-name read indexes + FTS coverage restricted to chat roles.
--
-- The runner's cross-run prefix check (`read_latest_session_event_by_name`)
-- filtered events by (session_id, name) through the v51 delete-path index
-- (session_id prefix only), then sorted the matches with a TEMP B-TREE —
-- per run start. `read_agent_run_events_by_name` (decisions audit) and the
-- boot/5-min reaper's finished-event probe filtered by name alone with no
-- covering index at all. Two indexes make both reads index-only on the
-- filter columns; the rowid implicit in every index serves the
-- created-at-desc, rowid-desc tie-break when scanned in reverse.
--
-- `messages_fts` indexed EVERY message row, but both search consumers
-- (`search_messages`, `search_messages_ranked`) filter
-- `role IN ('user', 'assistant')` — tool/system rows (the highest-volume
-- class in agent sessions) were trigram-indexed at ~2.4× content size and
-- ~5× append cost for a match set the queries discard. The triggers now
-- guard on role; the migration issues the FTS 'delete' command for every
-- already-indexed non-chat row so the restricted index stays consistent.
-- Result-identical: the role filter remains in both queries.

CREATE INDEX IF NOT EXISTS idx_agent_run_events_session_name_created
    ON agent_run_events(session_id, name, created_at);

CREATE INDEX IF NOT EXISTS idx_agent_run_events_name_created
    ON agent_run_events(name, created_at);

DROP TRIGGER IF EXISTS messages_fts_insert;
DROP TRIGGER IF EXISTS messages_fts_update;
DROP TRIGGER IF EXISTS messages_fts_delete;

CREATE TRIGGER messages_fts_insert
AFTER INSERT ON messages
WHEN new.role IN ('user', 'assistant')
BEGIN
    INSERT INTO messages_fts(rowid, content) VALUES (new.id, new.content);
END;

CREATE TRIGGER messages_fts_update
AFTER UPDATE OF content ON messages
WHEN old.role IN ('user', 'assistant')
BEGIN
    INSERT INTO messages_fts(messages_fts, rowid, content)
        VALUES ('delete', old.id, old.content);
    INSERT INTO messages_fts(rowid, content) VALUES (new.id, new.content);
END;

CREATE TRIGGER messages_fts_delete
AFTER DELETE ON messages
WHEN old.role IN ('user', 'assistant')
BEGIN
    INSERT INTO messages_fts(messages_fts, rowid, content)
        VALUES ('delete', old.id, old.content);
END;

-- Evict the already-indexed tool/system rows (their content still lives in
-- `messages`; only the trigram entries go). Chat rows keep their entries, so
-- no rebuild is needed.
INSERT INTO messages_fts(messages_fts, rowid, content)
    SELECT 'delete', id, content FROM messages
    WHERE role NOT IN ('user', 'assistant');
