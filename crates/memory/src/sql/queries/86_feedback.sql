-- Operator message feedback: durable per-message
-- ratings with an optional note, keyed by (session_id, message_id).
-- name: read_message_feedback
SELECT message_id, rating, note, created_at, updated_at
FROM message_feedback
WHERE session_id = ?1
ORDER BY created_at, message_id
-- name: get_message_feedback
SELECT message_id, rating, note, created_at, updated_at
FROM message_feedback
WHERE session_id = ?1 AND message_id = ?2
-- name: upsert_message_feedback
INSERT INTO message_feedback (session_id, message_id, rating, note, created_at, updated_at)
VALUES (?1, ?2, ?3, ?4, ?5, ?6)
ON CONFLICT (session_id, message_id) DO UPDATE SET
    rating = excluded.rating,
    note = excluded.note,
    updated_at = MAX(message_feedback.updated_at, excluded.updated_at)
-- name: delete_message_feedback
DELETE FROM message_feedback WHERE session_id = ?1 AND message_id = ?2
-- name: message_role_is_assistant
SELECT role FROM messages WHERE session_id = ?1 AND id = ?2

-- Session-level feedback: recorded by
-- `/feedback <text>` without a model turn, listed newest-first.
-- name: insert_session_feedback
INSERT INTO session_feedback (id, session_id, text, created_at)
VALUES (?1, ?2, ?3, ?4)
-- name: read_session_feedback
SELECT id, session_id, text, created_at
FROM session_feedback
WHERE session_id = ?1
ORDER BY created_at DESC, id DESC
-- name: delete_session_feedback
DELETE FROM session_feedback WHERE session_id = ?1 AND id = ?2
