CREATE TABLE IF NOT EXISTS prompt_assets (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('system', 'runtime')),
    display_name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    body TEXT NOT NULL,
    source_path TEXT,
    built_in INTEGER NOT NULL DEFAULT 0 CHECK (built_in IN (0, 1)),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE INDEX IF NOT EXISTS idx_prompt_assets_kind
    ON prompt_assets(kind, built_in, display_name);

INSERT INTO prompt_assets (
    id, kind, display_name, description, body, source_path, built_in
)
SELECT
    'profile/' || id || '/system',
    'system',
    display_name || ' custom system prompt',
    'Migrated from the provider profile before prompt assets were introduced.',
    system_prompt,
    NULL,
    0
FROM provider_profiles
WHERE system_prompt IS NOT NULL AND trim(system_prompt) <> '';

ALTER TABLE provider_profiles RENAME TO provider_profiles_v28;

-- Hex-encoded legacy api_mode tag; the repository no longer spells it out.
CREATE TABLE provider_profiles (
    id TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    connection_id TEXT REFERENCES provider_connections(id) ON DELETE SET NULL,
    base_url TEXT NOT NULL DEFAULT '',
    api_key_ref TEXT,
    model TEXT NOT NULL,
    temperature REAL NOT NULL DEFAULT 0.0,
    timeout_seconds INTEGER NOT NULL DEFAULT 60,
    max_retries INTEGER NOT NULL DEFAULT 3,
    provider_type TEXT CHECK (provider_type IN ('local', 'cloud', 'hybrid')),
    api_mode TEXT NOT NULL DEFAULT 'chat_completions'
        CHECK (api_mode IN ('chat_completions', 'responses', CAST(X'616e7468726f7069635f6d65737361676573' AS TEXT))),
    experimental_text_tool_protocol INTEGER NOT NULL DEFAULT 0
        CHECK (experimental_text_tool_protocol IN (0, 1)),
    vision INTEGER NOT NULL DEFAULT 0 CHECK (vision IN (0, 1)),
    fallback_providers_json TEXT NOT NULL DEFAULT '[]'
        CHECK (json_valid(fallback_providers_json)),
    request_options_json TEXT NOT NULL DEFAULT '{}'
        CHECK (json_valid(request_options_json)),
    secret_configured INTEGER NOT NULL DEFAULT 0 CHECK (secret_configured IN (0, 1)),
    max_iterations INTEGER NOT NULL DEFAULT 50,
    max_history_window INTEGER NOT NULL DEFAULT 40,
    max_tool_output_chars INTEGER NOT NULL DEFAULT 4000,
    compact_mode INTEGER NOT NULL DEFAULT 0 CHECK (compact_mode IN (0, 1)),
    tool_use_policy TEXT NOT NULL DEFAULT 'required_for_workspace_tasks'
        CHECK (tool_use_policy IN ('auto', 'required_for_workspace_tasks')),
    inline_images INTEGER NOT NULL DEFAULT 1 CHECK (inline_images IN (0, 1)),
    system_prompt_ids_json TEXT NOT NULL DEFAULT '[]'
        CHECK (json_valid(system_prompt_ids_json)),
    role TEXT NOT NULL DEFAULT 'big' CHECK (role IN ('big', 'small')),
    ordinal INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

INSERT INTO provider_profiles (
    id, display_name, connection_id, base_url, api_key_ref, model, temperature,
    timeout_seconds, max_retries, provider_type, api_mode,
    experimental_text_tool_protocol, vision, fallback_providers_json,
    request_options_json, secret_configured, max_iterations, max_history_window,
    max_tool_output_chars, compact_mode, tool_use_policy, inline_images,
    system_prompt_ids_json, role, ordinal, created_at, updated_at
)
SELECT
    id, display_name, connection_id, base_url, api_key_ref, model, temperature,
    timeout_seconds, max_retries, provider_type, api_mode,
    experimental_text_tool_protocol, vision, fallback_providers_json,
    request_options_json, secret_configured, max_iterations, max_history_window,
    max_tool_output_chars, compact_mode, tool_use_policy, inline_images,
    CASE
        WHEN system_prompt IS NULL OR trim(system_prompt) = '' THEN '[]'
        ELSE json_array('profile/' || id || '/system')
    END,
    role, ordinal, created_at, updated_at
FROM provider_profiles_v28;

DROP TABLE provider_profiles_v28;

CREATE INDEX IF NOT EXISTS idx_provider_profiles_connection
    ON provider_profiles(connection_id);
