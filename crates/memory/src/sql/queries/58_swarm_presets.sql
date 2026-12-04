-- Named SQL blocks for Swarm Crews (schema v59): named, saved swarm launch
-- presets. The runtime service (runtime::swarm_presets) owns payload
-- validation; save is an upsert by the UNIQUE name.

-- name: upsert_swarm_preset
INSERT INTO swarm_presets (id, name, payload_json, updated_at)
VALUES (:id, :name, :payload_json, :updated_at)
ON CONFLICT(name) DO UPDATE SET
    payload_json = excluded.payload_json,
    updated_at = excluded.updated_at

-- name: delete_swarm_preset
DELETE FROM swarm_presets WHERE id = :id

-- name: delete_swarm_preset_by_name
DELETE FROM swarm_presets WHERE name = :name

-- name: list_swarm_presets
SELECT * FROM swarm_presets ORDER BY name COLLATE NOCASE ASC

-- name: get_swarm_preset
SELECT * FROM swarm_presets WHERE id = :id

-- name: get_swarm_preset_by_name
SELECT * FROM swarm_presets WHERE name = :name
