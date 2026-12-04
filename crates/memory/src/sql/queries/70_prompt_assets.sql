-- Named SQL blocks for the durable prompt asset catalog.

-- name: upsert_prompt_asset
-- The DO UPDATE branch is guarded by a content-diff predicate (NULL-safe via
-- `IS NOT`): `initialize` re-imports every built-in asset on every boot, and
-- without the guard each boot rewrote ~60 unchanged rows, churning updated_at
-- and adding a fresh WAL frame set per gateway start. Identical content is a
-- no-op now; only a real change moves updated_at.
INSERT INTO prompt_assets
    (id, kind, display_name, description, body, source_path, built_in, updated_at)
VALUES
    (:id, :kind, :display_name, :description, :body, :source_path, :built_in, :updated_at)
ON CONFLICT(id) DO UPDATE SET
    kind = excluded.kind,
    display_name = excluded.display_name,
    description = excluded.description,
    body = excluded.body,
    source_path = excluded.source_path,
    built_in = excluded.built_in,
    updated_at = excluded.updated_at
WHERE kind IS NOT excluded.kind
   OR display_name IS NOT excluded.display_name
   OR description IS NOT excluded.description
   OR body IS NOT excluded.body
   OR source_path IS NOT excluded.source_path
   OR built_in IS NOT excluded.built_in

-- name: list_prompt_assets
SELECT * FROM prompt_assets ORDER BY kind ASC, built_in DESC, display_name ASC, id ASC

-- name: list_system_prompts
SELECT * FROM prompt_assets WHERE kind = 'system' ORDER BY built_in DESC, display_name ASC, id ASC

-- name: get_prompt_asset
SELECT * FROM prompt_assets WHERE id = :id


