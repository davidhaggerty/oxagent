-- name: upsert_push_subscription
INSERT OR REPLACE INTO push_subscriptions (endpoint, device_id, p256dh, auth, user_agent, created_at, last_push_at)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
-- name: list_push_subscriptions
SELECT endpoint, device_id, p256dh, auth, user_agent, created_at, last_push_at
FROM push_subscriptions
ORDER BY created_at
-- name: delete_push_subscription
DELETE FROM push_subscriptions
WHERE endpoint = ?1
-- name: touch_push_subscription
UPDATE push_subscriptions
SET last_push_at = ?2
WHERE endpoint = ?1
-- name: delete_push_subscriptions_for_device
DELETE FROM push_subscriptions
WHERE device_id = ?1
