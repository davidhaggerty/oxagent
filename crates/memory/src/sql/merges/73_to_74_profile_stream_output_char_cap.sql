-- v73 → v74: per-profile streaming runaway-output budget (chars). NULL = the
-- built-in 200,000-char guard; a value replaces it for that profile (the
-- long-think-model raise case). Additive; validity is enforced app-side
-- (config validation, gateway upsert), so the column stays droppable for
-- migration-chain tests.
ALTER TABLE provider_profiles ADD COLUMN stream_output_char_cap INTEGER;
