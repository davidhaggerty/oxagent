-- A retired transport must not become a live request using a different protocol.
-- Retain endpoints, references, profile bindings and archive flags for editing.
DROP INDEX IF EXISTS idx_provider_profiles_connection;

ALTER TABLE provider_connections RENAME TO provider_connections_v106;
CREATE TABLE IF NOT EXISTS provider_connections (
    id TEXT PRIMARY KEY,
    display_name TEXT,
    base_url TEXT NOT NULL,
    api_key_ref TEXT,
    provider_type TEXT CHECK (provider_type IN ('local', 'cloud', 'hybrid')),
    api_mode TEXT NOT NULL DEFAULT 'chat_completions'
        CHECK (api_mode IN ('chat_completions', 'responses', 'disabled')),
    auth_mode TEXT NOT NULL DEFAULT 'api_key'
        CHECK (auth_mode IN ('api_key', 'chatgpt_subscription')),
    timeout_seconds INTEGER NOT NULL DEFAULT 60,
    max_retries INTEGER NOT NULL DEFAULT 3,
    request_options_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(request_options_json)),
    headers_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(headers_json)),
    reasoning_effort TEXT CHECK (reasoning_effort IS NULL OR reasoning_effort IN
        ('off', 'minimal', 'low', 'medium', 'high', 'max')),
    thinking_style TEXT CHECK (thinking_style IS NULL OR thinking_style IN
        ('glm_toggle', 'glm_effort', 'qwen_toggle', 'deepseek_thinking',
         'numeric_effort', 'deepseek_model', 'openrouter_effort', 'effort',
         'responses_effort', 'none')),
    secret_configured INTEGER NOT NULL DEFAULT 0 CHECK (secret_configured IN (0, 1)),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
INSERT INTO provider_connections (
    id, display_name, base_url, api_key_ref, provider_type, api_mode, auth_mode,
    timeout_seconds, max_retries, request_options_json, headers_json, reasoning_effort,
    thinking_style, secret_configured, created_at, updated_at
)
SELECT
    id, display_name, base_url, api_key_ref, provider_type,
    CASE api_mode WHEN 'messages' THEN 'disabled' ELSE api_mode END, auth_mode,
    timeout_seconds, max_retries, request_options_json, headers_json, reasoning_effort,
    NULLIF(thinking_style, 'messages_budget'), secret_configured, created_at,
    updated_at
FROM provider_connections_v106;
DROP TABLE provider_connections_v106;

ALTER TABLE provider_profiles RENAME TO provider_profiles_v106;
CREATE TABLE IF NOT EXISTS provider_profiles (
    id TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    display_name_custom INTEGER NOT NULL DEFAULT 0 CHECK (display_name_custom IN (0, 1)),
    connection_id TEXT REFERENCES provider_connections(id) ON DELETE SET NULL,
    base_url TEXT NOT NULL DEFAULT '',
    api_key_ref TEXT,
    model TEXT NOT NULL,
    temperature REAL NOT NULL DEFAULT 0.0,
    timeout_seconds INTEGER NOT NULL DEFAULT 60,
    max_retries INTEGER NOT NULL DEFAULT 3,
    provider_type TEXT CHECK (provider_type IN ('local', 'cloud', 'hybrid')),
    api_mode TEXT NOT NULL DEFAULT 'chat_completions'
        CHECK (api_mode IN ('chat_completions', 'responses', 'disabled')),
    auth_mode TEXT NOT NULL DEFAULT 'api_key'
        CHECK (auth_mode IN ('api_key', 'chatgpt_subscription')),
    experimental_text_tool_protocol INTEGER NOT NULL DEFAULT 0 CHECK (experimental_text_tool_protocol IN (0, 1)),
    recover_leaked_tool_calls INTEGER NOT NULL DEFAULT 0 CHECK (recover_leaked_tool_calls IN (0, 1)),
    vision INTEGER NOT NULL DEFAULT 0 CHECK (vision IN (0, 1)),
    fallback_providers_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(fallback_providers_json)),
    request_options_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(request_options_json)),
    headers_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(headers_json)),
    reasoning_effort TEXT CHECK (reasoning_effort IS NULL OR reasoning_effort IN
        ('off', 'minimal', 'low', 'medium', 'high', 'max')),
    thinking_style TEXT CHECK (thinking_style IS NULL OR thinking_style IN
        ('glm_toggle', 'glm_effort', 'qwen_toggle', 'deepseek_thinking',
         'numeric_effort', 'deepseek_model', 'openrouter_effort', 'effort',
         'responses_effort', 'none')),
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
    archived INTEGER NOT NULL DEFAULT 0 CHECK (archived IN (0, 1)),
    context_window_tokens INTEGER,
    stream_output_char_cap INTEGER,
    stream_stall_seconds INTEGER,
    turn_text_char_cap INTEGER CHECK (turn_text_char_cap BETWEEN 0 AND 8000000),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
INSERT INTO provider_profiles (
    id, display_name, display_name_custom, connection_id, base_url, api_key_ref, model,
    temperature, timeout_seconds, max_retries, provider_type, api_mode, auth_mode,
    experimental_text_tool_protocol, recover_leaked_tool_calls, vision,
    fallback_providers_json, request_options_json, headers_json, reasoning_effort,
    thinking_style, secret_configured, max_iterations, max_history_window,
    max_tool_output_chars, compact_mode, tool_use_policy, inline_images,
    system_prompt_ids_json, role, ordinal, archived, context_window_tokens,
    stream_output_char_cap, stream_stall_seconds, turn_text_char_cap, created_at,
    updated_at
)
SELECT
    id, display_name, display_name_custom, connection_id, base_url, api_key_ref, model,
    temperature, timeout_seconds, max_retries, provider_type,
    CASE api_mode WHEN 'messages' THEN 'disabled' ELSE api_mode END, auth_mode,
    experimental_text_tool_protocol, recover_leaked_tool_calls, vision,
    fallback_providers_json, request_options_json, headers_json, reasoning_effort,
    NULLIF(thinking_style, 'messages_budget'), secret_configured, max_iterations,
    max_history_window, max_tool_output_chars, compact_mode, tool_use_policy,
    inline_images, system_prompt_ids_json, role, ordinal, archived,
    context_window_tokens, stream_output_char_cap, stream_stall_seconds,
    turn_text_char_cap, created_at, updated_at
FROM provider_profiles_v106;
DROP TABLE provider_profiles_v106;

CREATE INDEX idx_provider_profiles_connection ON provider_profiles(connection_id);
