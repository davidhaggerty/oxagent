-- Provider profiles gain an explicit authentication mode: 'api_key' (the
-- default — resolve an API-key secret, unchanged behavior) or
-- 'chatgpt_subscription' (the ChatGPT-plan Responses route, authenticated by
-- the sign-in credential store). Non-destructive: one column with a constant
-- default, so every existing row reads as the API-key profile it already is.
ALTER TABLE provider_profiles ADD COLUMN auth_mode TEXT NOT NULL DEFAULT 'api_key'
    CHECK (auth_mode IN ('api_key', 'chatgpt_subscription'));
