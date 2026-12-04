-- v83 → v84: per-profile stream-stall budget (seconds) on provider_profiles.
-- The longest a streaming response may produce keep-alives without a chunk
-- carrying model output before the stream is reaped. NULL = the built-in
-- 600 s watch; a value replaces it for that profile (the model that never
-- legitimately pauses — a wedged upstream otherwise freezes the run for ten
-- minutes per attempt). Additive; validity is enforced app-side (config
-- validation, gateway upsert), so the column stays droppable for
-- migration-chain tests.
ALTER TABLE provider_profiles ADD COLUMN stream_stall_seconds INTEGER;
