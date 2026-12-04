-- Provider connections gain an explicit authentication mode: 'api_key' (the
-- default — one shared API-key secret, unchanged behavior) or
-- 'chatgpt_subscription' (the connection IS the ChatGPT-plan sign-in: no key,
-- the pinned public API root, and every profile under it rides the plan
-- Responses route). Non-destructive: one column with a constant default, so
-- every existing row reads as the API-key connection it already is.
ALTER TABLE provider_connections ADD COLUMN auth_mode TEXT NOT NULL DEFAULT 'api_key'
    CHECK (auth_mode IN ('api_key', 'chatgpt_subscription'));
