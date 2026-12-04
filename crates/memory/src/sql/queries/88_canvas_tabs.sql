-- Canvas panel tabs: one durable row per Canvas surface (a loopback browser
-- view, a generated HTML doc, a workspace-file artifact). Listed
-- oldest-first so the tab strip renders in creation order; retention
-- (per-session cap) is enforced by the service through prune_canvas_tabs.
-- name: upsert_canvas_tab
INSERT INTO canvas_tabs (id, session_id, kind, title, url, content_path, source, created_at, updated_at)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
ON CONFLICT(id) DO UPDATE SET
    kind = excluded.kind,
    title = excluded.title,
    url = excluded.url,
    content_path = excluded.content_path,
    source = excluded.source,
    updated_at = excluded.updated_at
-- name: get_canvas_tab
SELECT id, session_id, kind, title, url, content_path, source, created_at, updated_at
FROM canvas_tabs
WHERE session_id = ?1 AND id = ?2
-- name: list_canvas_tabs
SELECT id, session_id, kind, title, url, content_path, source, created_at, updated_at
FROM canvas_tabs
WHERE session_id = ?1
ORDER BY created_at, id
-- name: delete_canvas_tab
DELETE FROM canvas_tabs WHERE session_id = ?1 AND id = ?2
-- name: clear_canvas_tabs
DELETE FROM canvas_tabs WHERE session_id = ?1
-- name: list_canvas_tabs_after
-- Ordered newest-first: the retention prune reads the rows beyond the newest
-- `keep` by offset (the store method slices + deletes them in one
-- transaction) and the snapshot read reverses the slice.
SELECT id, session_id, kind, title, url, content_path, source, created_at, updated_at
FROM canvas_tabs
WHERE session_id = ?1
ORDER BY created_at DESC, id DESC
