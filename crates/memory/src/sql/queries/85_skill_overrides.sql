-- Skill enable/disable overrides.
--
-- Skills are filesystem-only packages; this table records only the operator's
-- per-skill enabled state. Absent row ⇒ enabled (default-on).

-- name: upsert_skill_override
INSERT INTO skill_overrides (scope, name, enabled, updated_at)
VALUES (?1, ?2, ?3, CURRENT_TIMESTAMP)
ON CONFLICT(scope, name) DO UPDATE SET
    enabled = excluded.enabled,
    updated_at = CURRENT_TIMESTAMP

-- name: read_skill_overrides
-- Every override row. Used to layer enabled state onto a discovered catalog.
SELECT scope, name, enabled FROM skill_overrides
