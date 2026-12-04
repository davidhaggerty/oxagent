-- v58 → v59: Swarm Crews — named, saved swarm launch presets.
--
-- One table; the payload (roster, per-worker thinking levels, worker slots,
-- approval mode, child sandbox, apply policy, wave channel) is a validated
-- JSON blob typed by shared::swarm::SwarmPresetPayload. name is UNIQUE so
-- save-by-name is an upsert; ids are uuids minted by the service.
-- Crews are global (gateway-backed), not per-session.

CREATE TABLE IF NOT EXISTS swarm_presets (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    payload_json TEXT NOT NULL CHECK (json_valid(payload_json)),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
