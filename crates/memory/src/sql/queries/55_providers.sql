-- Named SQL blocks for provider connections + profiles (schema v29).
--
-- Providers and model profiles persist here, not in the TOML config file. A
-- connection owns one endpoint + one API key (the key itself lives in the 0600
-- secrets.json file store, referenced by api_key_ref); profiles reference a
-- connection and layer on model + behavior. The runtime hydrates these into
-- the in-memory Config at load/reload (see runtime::hydrate_providers).

-- name: upsert_provider_connection
-- Update in place so attached profiles keep their connection_id. SQLite's
-- INSERT OR REPLACE deletes the parent row before inserting the replacement,
-- which would trigger ON DELETE SET NULL on provider_profiles.
INSERT INTO provider_connections
    (id, display_name, base_url, api_key_ref, provider_type, api_mode,
     auth_mode, timeout_seconds, max_retries, request_options_json,
     headers_json, reasoning_effort, thinking_style, secret_configured,
     updated_at)
VALUES
    (:id, :display_name, :base_url, :api_key_ref, :provider_type, :api_mode,
     :auth_mode, :timeout_seconds, :max_retries, :request_options_json,
     :headers_json, :reasoning_effort, :thinking_style, :secret_configured,
     :updated_at)
ON CONFLICT(id) DO UPDATE SET
    display_name = excluded.display_name,
    base_url = excluded.base_url,
    api_key_ref = excluded.api_key_ref,
    provider_type = excluded.provider_type,
    api_mode = excluded.api_mode,
    auth_mode = excluded.auth_mode,
    timeout_seconds = excluded.timeout_seconds,
    max_retries = excluded.max_retries,
    request_options_json = excluded.request_options_json,
    headers_json = excluded.headers_json,
    reasoning_effort = excluded.reasoning_effort,
    thinking_style = excluded.thinking_style,
    secret_configured = excluded.secret_configured,
    updated_at = excluded.updated_at

-- name: delete_provider_connection
DELETE FROM provider_connections WHERE id = :id

-- name: list_provider_connections
SELECT * FROM provider_connections ORDER BY id ASC

-- name: upsert_provider_profile
-- Update in place so the full column set mirrors AgentConfig and
-- the row is the single source of truth for the profile (no separate behavior
-- table). ordinal preserves the insertion/list order across reloads.
--
-- ON CONFLICT DO UPDATE, not INSERT OR REPLACE: REPLACE deletes the row first,
-- which would reset `archived` and `created_at` to their defaults. Both belong
-- to whoever owns that state (the archive route, the first insert), so every
-- other column is restated and these two are carried.
INSERT INTO provider_profiles
    (id, display_name, display_name_custom, connection_id, base_url, api_key_ref, model, temperature,
     timeout_seconds, max_retries, provider_type, api_mode, auth_mode,
     experimental_text_tool_protocol, recover_leaked_tool_calls, vision, fallback_providers_json,
     request_options_json, headers_json, reasoning_effort, thinking_style,
     secret_configured, max_iterations, max_history_window,
     max_tool_output_chars, compact_mode, tool_use_policy, inline_images,
     system_prompt_ids_json, role, ordinal, context_window_tokens, stream_output_char_cap,
     stream_stall_seconds, updated_at)
VALUES
    (:id, :display_name, :display_name_custom, :connection_id, :base_url, :api_key_ref, :model, :temperature,
     :timeout_seconds, :max_retries, :provider_type, :api_mode, :auth_mode,
     :experimental_text_tool_protocol, :recover_leaked_tool_calls, :vision, :fallback_providers_json,
     :request_options_json, :headers_json, :reasoning_effort, :thinking_style,
     :secret_configured, :max_iterations, :max_history_window,
     :max_tool_output_chars, :compact_mode, :tool_use_policy, :inline_images,
     :system_prompt_ids_json, :role, :ordinal, :context_window_tokens, :stream_output_char_cap,
     :stream_stall_seconds, :updated_at)
ON CONFLICT(id) DO UPDATE SET
    display_name = excluded.display_name,
    display_name_custom = excluded.display_name_custom,
    connection_id = excluded.connection_id,
    base_url = excluded.base_url,
    api_key_ref = excluded.api_key_ref,
    model = excluded.model,
    temperature = excluded.temperature,
    timeout_seconds = excluded.timeout_seconds,
    max_retries = excluded.max_retries,
    provider_type = excluded.provider_type,
    api_mode = excluded.api_mode,
    auth_mode = excluded.auth_mode,
    experimental_text_tool_protocol = excluded.experimental_text_tool_protocol,
    recover_leaked_tool_calls = excluded.recover_leaked_tool_calls,
    vision = excluded.vision,
    fallback_providers_json = excluded.fallback_providers_json,
    request_options_json = excluded.request_options_json,
    headers_json = excluded.headers_json,
    reasoning_effort = excluded.reasoning_effort,
    thinking_style = excluded.thinking_style,
    secret_configured = excluded.secret_configured,
    max_iterations = excluded.max_iterations,
    max_history_window = excluded.max_history_window,
    max_tool_output_chars = excluded.max_tool_output_chars,
    compact_mode = excluded.compact_mode,
    tool_use_policy = excluded.tool_use_policy,
    inline_images = excluded.inline_images,
    system_prompt_ids_json = excluded.system_prompt_ids_json,
    role = excluded.role,
    ordinal = excluded.ordinal,
    context_window_tokens = excluded.context_window_tokens,
    stream_output_char_cap = excluded.stream_output_char_cap,
    stream_stall_seconds = excluded.stream_stall_seconds,
    updated_at = excluded.updated_at

-- name: delete_provider_profile
DELETE FROM provider_profiles WHERE id = :id

-- name: list_provider_profiles
SELECT * FROM provider_profiles ORDER BY ordinal ASC, id ASC

-- name: count_provider_profiles
SELECT COUNT(*) FROM provider_profiles

-- name: provider_profile_ordinal
-- Resolve the ordinal for an insert/update in one round-trip without loading
-- every profile row. Column 1 is the existing row's ordinal (NULL if the id is
-- new); column 2 is the current max ordinal across all profiles (-1 when the
-- table is empty). Both subqueries are served by the rowid / id lookups, so
-- this replaces the prior SELECT * + Rust max() scan.
SELECT
    (SELECT ordinal FROM provider_profiles WHERE id = ?1) AS existing,
    (SELECT COALESCE(MAX(ordinal), -1) FROM provider_profiles) AS max_ordinal

-- name: set_provider_profile_role
-- Narrow write for the one profile field that is a usage-time choice rather
-- than profile identity: which side of a swarm the model plays. Touching only
-- this column keeps a role switch from rewriting — or blanking — the name the
-- operator stored on the row.
UPDATE provider_profiles SET role = :role, updated_at = :updated_at WHERE id = :id

-- name: set_provider_profile_archived
-- Narrow write for the archived latch. Like `role`, this is a state the
-- operator toggles where models are listed, never part of the profile form, so
-- it must not restate the row: a concurrent edit to a name or model survives an
-- archive, and archiving never rewrites the model string the run history and
-- artifact rows are keyed to.
UPDATE provider_profiles SET archived = :archived, updated_at = :updated_at WHERE id = :id

-- name: list_provider_profile_ids_by_connection
-- The cascade targets for a connection-level archive: every profile riding
-- the connection, in stable list order, whatever its current latch is.
SELECT id FROM provider_profiles WHERE connection_id = :connection_id ORDER BY ordinal ASC, id ASC

-- name: set_provider_profiles_archived_by_connection
-- Wholesale archive/restore for a canceled provider: the same narrow latch
-- write as `set_provider_profile_archived`, fanned out across every profile
-- on the connection. Like the per-profile write, it never restates identity
-- columns — names, models, and keys survive the cascade untouched.
UPDATE provider_profiles SET archived = :archived, updated_at = :updated_at
WHERE connection_id = :connection_id
