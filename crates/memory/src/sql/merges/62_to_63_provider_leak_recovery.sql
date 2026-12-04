-- v62 -> v63: per-provider opt-in for leaked tool-call markup recovery.
-- The runner's text_tool_calls recovery used to be a single global loop
-- flag; recovery is now scoped to the provider profiles the operator
-- marks as leak-prone (hosts that return the model's tool calls as
-- inline markup in content). Non-destructive: one column, default off.
ALTER TABLE provider_profiles ADD COLUMN recover_leaked_tool_calls BOOLEAN NOT NULL DEFAULT 0 CHECK (recover_leaked_tool_calls IN (0, 1));
