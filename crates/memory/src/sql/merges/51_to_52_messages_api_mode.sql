-- v51 databases carry the vendor-named 'anthropic_messages' api_mode in the
-- provider_connections / provider_profiles CHECK constraints and in any
-- stored rows. The wire format renames to the vendor-neutral 'messages'
-- (its /v1/messages endpoint, alongside 'chat_completions' and 'responses'):
-- rebuild both tables with the new CHECK and rewrite stored values in the
-- same pass. provider_profiles is rebuilt too because SQLite rewrites its
-- child foreign-key reference to the temporarily renamed parent, which would
-- otherwise dangle after the swap. Forward repair migration: fresh databases
-- already receive 'messages' from schema.sql, while existing v51 files keep
-- every row and index as they advance to v52.

DROP INDEX IF EXISTS idx_provider_profiles_connection;

ALTER TABLE provider_connections RENAME TO provider_connections_v51;
CREATE TABLE provider_connections (
    id TEXT PRIMARY KEY,
    display_name TEXT,
    base_url TEXT NOT NULL,
    api_key_ref TEXT,
    provider_type TEXT CHECK (provider_type IN ('local', 'cloud', 'hybrid')),
    api_mode TEXT NOT NULL DEFAULT 'chat_completions'
        CHECK (api_mode IN ('chat_completions', 'responses', 'messages')),
    timeout_seconds INTEGER NOT NULL DEFAULT 60,
    max_retries INTEGER NOT NULL DEFAULT 3,
    request_options_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(request_options_json)),
    secret_configured INTEGER NOT NULL DEFAULT 0 CHECK (secret_configured IN (0, 1)),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
INSERT INTO provider_connections (
    id, display_name, base_url, api_key_ref, provider_type, api_mode,
    timeout_seconds, max_retries, request_options_json, secret_configured,
    created_at, updated_at
)
SELECT id, display_name, base_url, api_key_ref, provider_type,
       CASE api_mode WHEN 'anthropic_messages' THEN 'messages' ELSE api_mode END,
       timeout_seconds, max_retries, request_options_json, secret_configured,
       created_at, updated_at
FROM provider_connections_v51;
DROP TABLE provider_connections_v51;

ALTER TABLE provider_profiles RENAME TO provider_profiles_v51;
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
        CHECK (api_mode IN ('chat_completions', 'responses', 'messages')),
    experimental_text_tool_protocol INTEGER NOT NULL DEFAULT 0 CHECK (experimental_text_tool_protocol IN (0, 1)),
    vision INTEGER NOT NULL DEFAULT 0 CHECK (vision IN (0, 1)),
    fallback_providers_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(fallback_providers_json)),
    request_options_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(request_options_json)),
    secret_configured INTEGER NOT NULL DEFAULT 0 CHECK (secret_configured IN (0, 1)),
    max_iterations INTEGER NOT NULL DEFAULT 64,
    max_history_window INTEGER NOT NULL DEFAULT 40,
    max_tool_output_chars INTEGER NOT NULL DEFAULT 4000,
    compact_mode INTEGER NOT NULL DEFAULT 0 CHECK (compact_mode IN (0, 1)),
    tool_use_policy TEXT NOT NULL DEFAULT 'required_for_workspace_tasks'
        CHECK (tool_use_policy IN ('auto', 'required_for_workspace_tasks')),
    inline_images INTEGER NOT NULL DEFAULT 1 CHECK (inline_images IN (0, 1)),
    system_prompt_ids_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(system_prompt_ids_json)),
    role TEXT NOT NULL DEFAULT 'big' CHECK (role IN ('big', 'small')),
    ordinal INTEGER NOT NULL DEFAULT 0,
    context_window_tokens INTEGER,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
INSERT INTO provider_profiles (
    id, display_name, connection_id, base_url, api_key_ref, model,
    temperature, timeout_seconds, max_retries, provider_type, api_mode,
    experimental_text_tool_protocol, vision, fallback_providers_json,
    request_options_json, secret_configured, max_iterations,
    max_history_window, max_tool_output_chars, compact_mode, tool_use_policy,
    inline_images, system_prompt_ids_json, role, ordinal,
    context_window_tokens, created_at, updated_at
)
SELECT id, display_name, connection_id, base_url, api_key_ref, model,
       temperature, timeout_seconds, max_retries, provider_type,
       CASE api_mode WHEN 'anthropic_messages' THEN 'messages' ELSE api_mode END,
       experimental_text_tool_protocol, vision, fallback_providers_json,
       request_options_json, secret_configured, max_iterations,
       max_history_window, max_tool_output_chars, compact_mode, tool_use_policy,
       inline_images, system_prompt_ids_json, role, ordinal,
       context_window_tokens, created_at, updated_at
FROM provider_profiles_v51;
DROP TABLE provider_profiles_v51;

CREATE INDEX IF NOT EXISTS idx_provider_profiles_connection
    ON provider_profiles(connection_id);
