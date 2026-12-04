-- Global prompt drafts: operator-authored reusable prompt snippets recalled
-- from the composer. Listed newest-first; `tags_json` is the hook for the
-- planned project grouping.
-- name: list_prompt_drafts
SELECT id, title, body, tags_json, created_at, updated_at
FROM prompt_drafts
ORDER BY updated_at DESC, id
-- name: get_prompt_draft
SELECT id, title, body, tags_json, created_at, updated_at
FROM prompt_drafts
WHERE id = ?1
-- name: insert_prompt_draft
INSERT INTO prompt_drafts (id, title, body, tags_json, created_at, updated_at)
VALUES (?1, ?2, ?3, ?4, ?5, ?6)
-- name: update_prompt_draft
UPDATE prompt_drafts
SET title = ?2, body = ?3, tags_json = ?4, updated_at = ?5
WHERE id = ?1
-- name: delete_prompt_draft
DELETE FROM prompt_drafts WHERE id = ?1
