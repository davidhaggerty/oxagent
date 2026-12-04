-- name: record_device
INSERT OR REPLACE INTO devices (device_id, name, token_hash, created_at, last_seen_at, last_ip, revoked_at)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
-- name: list_devices
SELECT device_id, name, token_hash, created_at, last_seen_at, last_ip, revoked_at
FROM devices
ORDER BY created_at
-- name: find_device_by_token_hash
SELECT device_id, name, token_hash, created_at, last_seen_at, last_ip, revoked_at
FROM devices
WHERE token_hash = ?1 AND revoked_at IS NULL
-- name: revoke_device
UPDATE devices
SET revoked_at = ?2
WHERE device_id = ?1 AND revoked_at IS NULL
-- name: touch_device
UPDATE devices
SET last_seen_at = ?2, last_ip = ?3
WHERE device_id = ?1
-- name: purge_revoked_devices
DELETE FROM devices
WHERE revoked_at IS NOT NULL
