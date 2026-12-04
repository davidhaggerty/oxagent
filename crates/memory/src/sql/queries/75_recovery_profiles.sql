-- Named SQL blocks for configurable OxLoop recovery profiles.

-- name: upsert_recovery_profile
-- Same content-diff guard as `upsert_prompt_asset`: built-in rows are
-- re-imported on every boot; identical content must not rewrite the row or
-- churn updated_at (NULL-safe comparison via `IS NOT`).
INSERT INTO recovery_profiles
    (id, display_name, description, routes_json, source_path, built_in, updated_at)
VALUES
    (:id, :display_name, :description, :routes_json, :source_path, :built_in, :updated_at)
ON CONFLICT(id) DO UPDATE SET
    display_name = excluded.display_name,
    description = excluded.description,
    routes_json = excluded.routes_json,
    source_path = excluded.source_path,
    built_in = excluded.built_in,
    updated_at = excluded.updated_at
WHERE display_name IS NOT excluded.display_name
   OR description IS NOT excluded.description
   OR routes_json IS NOT excluded.routes_json
   OR source_path IS NOT excluded.source_path
   OR built_in IS NOT excluded.built_in

-- name: list_recovery_profiles
SELECT * FROM recovery_profiles ORDER BY built_in DESC, display_name ASC, id ASC

-- name: get_recovery_profile
SELECT * FROM recovery_profiles WHERE id = :id

-- name: get_active_recovery_profile_id
SELECT active_profile_id FROM recovery_settings WHERE id = 1

-- name: set_active_recovery_profile_id
INSERT INTO recovery_settings (id, active_profile_id, updated_at)
VALUES (1, :active_profile_id, :updated_at)
ON CONFLICT(id) DO UPDATE SET
    active_profile_id = excluded.active_profile_id,
    updated_at = excluded.updated_at
