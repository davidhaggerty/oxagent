-- Named SQL blocks for session + message persistence: CRUD, archive/hidden
-- filtering, history windows, FTS search, and feedback-adjacent reads.
-- name: ensure_session_exists
INSERT OR IGNORE INTO sessions (id, created_at, updated_at, metadata_json)
VALUES (?1, ?2, ?3, '{}')
-- name: insert_message
INSERT INTO messages (
    session_id,
    role,
    content,
    timestamp,
    tool_calls_json,
    tool_results_json,
    attachments_json,
    tool_call_id,
    model,
    reasoning_content,
    reasoning_ms,
    held,
    origin
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
-- name: list_sessions
SELECT id FROM sessions ORDER BY updated_at DESC, id
-- name: list_child_sessions
-- The delegation children of one session (`parent_session_id` is stamped by
-- `create_swarm_session`/`create_consult_session`). Oldest first so callers
-- that walk children (e.g. the approvals surface aggregating a parent's
-- pending child approvals) do so in deterministic spawn order.
SELECT id FROM sessions WHERE parent_session_id = ?1 ORDER BY created_at, id
-- name: read_delegation_child_metadata
SELECT id, created_at, updated_at, title, channel, metadata_json, parent_session_id, wave_index
FROM sessions
WHERE parent_session_id = ?1 AND hidden = 0
ORDER BY created_at, id
-- name: list_visible_sessions
-- Same ordering as `list_sessions`, skipping the benchmark runner's hidden
-- bookkeeping sessions (see `read_visible_session_metadata`).
SELECT id FROM sessions WHERE hidden = 0 ORDER BY updated_at DESC, id
-- name: read_session_metadata
SELECT id, created_at, updated_at, title, channel, metadata_json, parent_session_id, wave_index
FROM sessions
WHERE id = ?1
-- name: read_all_session_metadata
-- Every session's metadata in one round-trip. Backs the session-list handler,
-- which previously issued one read_session_metadata query per session (an
-- N+1). Ordered by recency so the list view renders newest-first without a
-- separate id-only pass; the row count is bounded by the session count, which
-- for this single-user app stays small, and the desktop caps the rendered list.
SELECT id, created_at, updated_at, title, channel, metadata_json, parent_session_id, wave_index
FROM sessions
ORDER BY updated_at DESC, id
-- name: read_visible_session_metadata
-- Same projection as `read_all_session_metadata`, filtered to sessions the
-- operator can see. `hidden` is a virtual generated column over the
-- `oxagent.hidden` metadata key (set by the benchmark runner on its bookkeeping
-- sessions), so the filter costs a json_extract per row instead of
-- deserializing metadata for 60%+ of the table just to discard it in Rust.
SELECT id, created_at, updated_at, title, channel, metadata_json, parent_session_id, wave_index
FROM sessions
WHERE hidden = 0
ORDER BY updated_at DESC, id
-- name: list_sessions_archive_view
-- The sessions-list handler's id source: one archive slice selected in SQL
-- (`?1` = 0 live threads / 1 archived), via the `archived` virtual generated
-- column over `oxagent.archived`. The handler previously fetched every
-- visible id and dropped archived rows in Rust after building them.
SELECT id FROM sessions WHERE hidden = 0 AND archived = ?1 ORDER BY updated_at DESC, id
-- name: read_session_metadata_archive_view
-- Same projection as `read_visible_session_metadata`, scoped to the one
-- archive slice the list view serves.
SELECT id, created_at, updated_at, title, channel, metadata_json, parent_session_id, wave_index
FROM sessions
WHERE hidden = 0 AND archived = ?1
ORDER BY updated_at DESC, id
-- name: session_tool_success_stats
-- Per-session tool-result success tally: one row per role='tool' result
-- message; a result counts as errored when any tool_results entry carries a
-- non-null `error`. Feeds the /stats + Activity success-rate surface.
SELECT COUNT(*) AS total,
       COALESCE(SUM(CASE WHEN EXISTS (
           SELECT 1 FROM json_each(messages.tool_results_json) AS tr
           WHERE json_extract(tr.value, '$.error') IS NOT NULL
       ) THEN 1 ELSE 0 END), 0) AS errors
FROM messages
WHERE session_id = ?1 AND role = 'tool'
-- name: count_sessions
SELECT COUNT(*) FROM sessions
-- name: session_exists
SELECT 1 FROM sessions WHERE id = ?1 LIMIT 1
-- name: read_session_title
SELECT title FROM sessions WHERE id = ?1
-- name: read_history_summary
SELECT role, content
FROM messages
WHERE session_id = ?1
ORDER BY id
LIMIT ?2
-- name: delete_session
DELETE FROM sessions WHERE id = ?1
-- name: read_message_role_at_index
SELECT role
FROM messages
WHERE session_id = ?1
ORDER BY id
LIMIT 1 OFFSET ?2
-- name: truncate_messages_from_index
DELETE FROM messages
WHERE session_id = ?1
  AND id >= (
      SELECT id
      FROM messages
      WHERE session_id = ?1
      ORDER BY id
      LIMIT 1 OFFSET ?2
  )
-- name: clear_sessions
DELETE FROM sessions
-- name: insert_session
INSERT INTO sessions (id, created_at, updated_at, title, channel, metadata_json, parent_session_id, wave_index)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
-- name: upsert_session
INSERT INTO sessions (id, created_at, updated_at, title, channel, metadata_json, parent_session_id, wave_index)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
ON CONFLICT(id) DO UPDATE SET
    created_at = excluded.created_at,
    updated_at = excluded.updated_at,
    title = excluded.title,
    channel = excluded.channel,
    metadata_json = excluded.metadata_json,
    parent_session_id = excluded.parent_session_id,
    wave_index = excluded.wave_index
-- name: read_messages
SELECT id, role, content, timestamp, tool_calls_json, tool_results_json, attachments_json, tool_call_id, model, reasoning_content, reasoning_ms, held, origin
FROM messages
WHERE session_id = ?1
ORDER BY id
-- name: read_recent_messages
SELECT id, role, content, timestamp, tool_calls_json, tool_results_json, attachments_json, tool_call_id, model, reasoning_content, reasoning_ms, held, origin
FROM messages
WHERE session_id = ?1
ORDER BY id DESC
LIMIT ?2
-- name: latest_assistant_message_id
-- The answer row a run just appended: the newest assistant message in the
-- session. Read once per run at the run's own terminal transaction, where the
-- loop has already written that run's final answer — a session runs one live
-- turn at a time, so the newest assistant row is this run's answer and never a
-- concurrent run's. NULL when the session has no assistant row yet.
SELECT MAX(id) FROM messages WHERE session_id = ?1 AND role = 'assistant'
-- name: read_message_page
-- One page of a session's transcript: newest-side backwards when ?2 is set,
-- oldest-side forward when ?4 is set, or newest/oldest initial window by ?5.
SELECT id, role, content, timestamp, tool_calls_json, tool_results_json, attachments_json, tool_call_id, model, reasoning_content, reasoning_ms, held, origin
FROM messages
WHERE session_id = ?1
  AND (?2 IS NULL OR id < ?2)
  AND (?4 IS NULL OR id > ?4)
ORDER BY
  CASE WHEN ?5 = 1 THEN id END ASC,
  CASE WHEN ?5 != 1 THEN id END DESC
LIMIT ?3
-- name: count_messages_all
SELECT COUNT(*) FROM messages
-- name: count_messages_after
SELECT COUNT(*) FROM messages WHERE session_id = ?1 AND (?2 IS NULL OR id > ?2)
-- name: count_messages_before
-- Messages strictly older than the given cursor (`?2` NULL = every message in
-- the session) — how many rows a window starting at that cursor is missing.
-- Reads through the same session index the page read uses, and is race-free
-- under concurrent appends: rows older than the cursor never change.
SELECT COUNT(*) FROM messages WHERE session_id = ?1 AND (?2 IS NULL OR id < ?2)
-- name: session_message_summary_for
-- Single round-trip summary for list views. Folds the count + first-user +
-- last-visible queries into one statement so a sidebar refresh issues one DB
-- round-trip per session instead of three. The count is the session row's
-- denormalized `message_count` (one primary-key read, not a scan of
-- `messages`); each remaining column is a scalar subquery that resolves to a
-- single LIMIT 1 index seek (idx_messages_session_role_id) and returns the
-- raw column (or NULL when the session has no matching row). Flat columns
-- (rather than a JSON blob) keep the Rust side free of JSON-in-JSON
-- double-encoding pitfalls.
SELECT
    (SELECT message_count FROM sessions WHERE id = ?1) AS message_count,
    (SELECT content FROM messages
       WHERE session_id = ?1 AND role = 'user'
       ORDER BY id LIMIT 1) AS first_user_content,
    (SELECT timestamp FROM messages
       WHERE session_id = ?1 AND role = 'user'
       ORDER BY id LIMIT 1) AS first_user_timestamp,
    (SELECT content FROM messages
       WHERE session_id = ?1 AND role NOT IN ('tool', 'system')
       ORDER BY id DESC LIMIT 1) AS last_visible_content,
    (SELECT timestamp FROM messages
       WHERE session_id = ?1 AND role NOT IN ('tool', 'system')
       ORDER BY id DESC LIMIT 1) AS last_visible_timestamp,
    (SELECT attachments_json FROM messages
       WHERE session_id = ?1 AND role NOT IN ('tool', 'system')
       ORDER BY id DESC LIMIT 1) AS last_visible_attachments
-- name: session_message_summaries_all
-- Same per-session summary columns as `session_message_summary_for`, but driven
-- by the `sessions` table so a single round-trip returns every session's
-- summary (one row per session, including message-less sessions). Used by
-- list views to collapse the per-session summary loop (N queries -> 1). The
-- count rides the row itself; the boundary row ids come out of one GROUP BY
-- pass over `messages`, and two primary-key joins fetch those rows' columns,
-- so a session costs two rowid seeks regardless of how many tool rows its
-- transcript ends with.
WITH bounds AS (
    SELECT session_id,
           MIN(CASE WHEN role = 'user' THEN id END) AS first_user_id,
           MAX(CASE WHEN role NOT IN ('tool', 'system') THEN id END) AS last_visible_id
    FROM messages
    GROUP BY session_id
)
SELECT
    s.id AS session_id,
    s.message_count AS message_count,
    fu.content AS first_user_content,
    fu.timestamp AS first_user_timestamp,
    lv.content AS last_visible_content,
    lv.timestamp AS last_visible_timestamp,
    lv.attachments_json AS last_visible_attachments
FROM sessions s
LEFT JOIN bounds b ON b.session_id = s.id
LEFT JOIN messages fu ON fu.id = b.first_user_id
LEFT JOIN messages lv ON lv.id = b.last_visible_id
-- name: session_message_summaries_archive_view
-- The visible-sessions summary query scoped to the one archive slice the
-- list view serves (`?1` = 0 live / 1 archived) — the slice filter applies to
-- `sessions` before the joins, not after. Same column shape as the other
-- summary-all queries (session_id first) so the summary construction is
-- shared.
WITH bounds AS (
    SELECT session_id,
           MIN(CASE WHEN role = 'user' THEN id END) AS first_user_id,
           MAX(CASE WHEN role NOT IN ('tool', 'system') THEN id END) AS last_visible_id
    FROM messages
    GROUP BY session_id
)
SELECT
    s.id AS session_id,
    s.message_count AS message_count,
    fu.content AS first_user_content,
    fu.timestamp AS first_user_timestamp,
    lv.content AS last_visible_content,
    lv.timestamp AS last_visible_timestamp,
    lv.attachments_json AS last_visible_attachments
FROM sessions s
LEFT JOIN bounds b ON b.session_id = s.id
LEFT JOIN messages fu ON fu.id = b.first_user_id
LEFT JOIN messages lv ON lv.id = b.last_visible_id
WHERE s.hidden = 0 AND s.archived = ?1
-- name: touch_session
UPDATE sessions SET updated_at = ?1 WHERE id = ?2
-- name: bump_session_message_count
-- Paired with every `insert_message` (inside the same transaction), so the
-- denormalized counter can never lag the rows it counts.
UPDATE sessions SET message_count = message_count + 1 WHERE id = ?1
-- name: decrement_session_message_count
-- Truncation counterpart of the bump; clamped at zero so an already-drifted
-- count can never go negative (a negative count would render as a nonsense
-- list row and is worse than an undercount).
UPDATE sessions SET message_count = MAX(message_count - ?2, 0) WHERE id = ?1
-- name: read_session_message_count
SELECT message_count FROM sessions WHERE id = ?1

-- name: search_messages
-- FTS5-backed message-content search across sessions.
-- The bound term is ONE literal phrase
-- wildcards/operators never reach the index — matched with unicode61
-- case-folding (SQLite LIKE was ASCII-only). One row per session — the most
-- recent user/assistant message matching — so a busy session can't crowd out
-- the rest. Token semantics: word/phrase match, not substring ("rust" no
-- longer hits "rusty"). Hidden sessions (benchmark bookkeeping) are excluded
-- with `s.hidden = 0` — search parity with the list views' SQL-side filter.
SELECT m.session_id, s.title, m.role, m.content, m.timestamp, s.channel, s.parent_session_id
FROM (
    SELECT m.id, m.session_id, m.role, m.content, m.timestamp,
           ROW_NUMBER() OVER (PARTITION BY m.session_id ORDER BY m.id DESC) AS rn
    FROM messages_fts f
    JOIN messages m ON m.id = f.rowid
    WHERE messages_fts MATCH ?1
      AND m.role IN ('user', 'assistant')
) m
JOIN sessions s ON s.id = m.session_id
WHERE m.rn = 1
  AND s.hidden = 0
ORDER BY m.id DESC
LIMIT ?2

-- name: search_messages_ranked
-- FTS5 relevance-ranked search (the `recall_sessions` tool's backend): no
-- per-session dedup, best matches first (bm25), newest tiebreak. Same
-- literal-phrase, unicode case-insensitive semantics as `search_messages`,
-- and the same hidden-session exclusion.
SELECT m.session_id, s.title, m.role, m.content, m.timestamp, s.channel, s.parent_session_id
FROM messages_fts f
JOIN messages m ON m.id = f.rowid
JOIN sessions s ON s.id = m.session_id
WHERE messages_fts MATCH ?1
  AND m.role IN ('user', 'assistant')
  AND s.hidden = 0
ORDER BY bm25(messages_fts), m.id DESC
LIMIT ?2

-- name: read_held_message_refs
-- The hold corpus for `decisions audit`: (session_id, message_id) of every
-- turn the loop held, newest first. Content loads through read_messages so
-- this reader stays a bare index.
SELECT session_id, id FROM messages
WHERE held = 1
ORDER BY timestamp DESC
LIMIT ?1
