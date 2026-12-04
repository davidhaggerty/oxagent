-- v32 -> v33: preserve token provenance, explicit reasoning counts, visible
-- reasoning estimates, raw provider usage, and request-attempt metadata on
-- interactive agent audit rows. Existing rows remain explicitly unknown;
-- they are never backfilled from text or from a guessed token formula.
ALTER TABLE agent_runs ADD COLUMN reported_reasoning_tokens INTEGER NOT NULL DEFAULT 0 CHECK (reported_reasoning_tokens >= 0);
ALTER TABLE agent_runs ADD COLUMN reasoning_tokens_complete INTEGER NOT NULL DEFAULT 0 CHECK (reasoning_tokens_complete IN (0, 1));
ALTER TABLE agent_runs ADD COLUMN estimated_reasoning_tokens INTEGER NOT NULL DEFAULT 0 CHECK (estimated_reasoning_tokens >= 0);
ALTER TABLE agent_runs ADD COLUMN usage_source TEXT NOT NULL DEFAULT 'unknown' CHECK (usage_source IN ('provider_reported', 'provider_components', 'mixed', 'unknown'));
ALTER TABLE agent_runs ADD COLUMN provider_attempts INTEGER CHECK (provider_attempts IS NULL OR provider_attempts >= 0);
ALTER TABLE agent_runs ADD COLUMN provider_retry_count INTEGER CHECK (provider_retry_count IS NULL OR provider_retry_count >= 0);
ALTER TABLE agent_runs ADD COLUMN provider_attempts_complete INTEGER NOT NULL DEFAULT 0 CHECK (provider_attempts_complete IN (0, 1));

ALTER TABLE agent_run_steps ADD COLUMN reasoning_tokens INTEGER CHECK (reasoning_tokens IS NULL OR reasoning_tokens >= 0);
ALTER TABLE agent_run_steps ADD COLUMN reasoning_tokens_estimate INTEGER CHECK (reasoning_tokens_estimate IS NULL OR reasoning_tokens_estimate >= 0);
ALTER TABLE agent_run_steps ADD COLUMN usage_source TEXT NOT NULL DEFAULT 'unknown' CHECK (usage_source IN ('provider_reported', 'provider_components', 'unknown'));
ALTER TABLE agent_run_steps ADD COLUMN provider_attempts INTEGER CHECK (provider_attempts IS NULL OR provider_attempts >= 0);
ALTER TABLE agent_run_steps ADD COLUMN raw_usage_json TEXT CHECK (raw_usage_json IS NULL OR json_valid(raw_usage_json));
