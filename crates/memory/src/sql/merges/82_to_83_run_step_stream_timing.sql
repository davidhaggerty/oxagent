-- v82 → v83: per-step stream timing columns. Five nullable window durations
-- (ms) capturing the streaming path's phase clocks for the model turn behind
-- each agent_run_steps row: connect + pre-stream retry ladder (stream_open_ms),
-- stream open → first output chunk (first_token_ms), and the decode windows —
-- blended (stream_decode_ms), then split reasoning vs content
-- (reasoning_decode_ms / content_decode_ms). Nullable: whole-turn responses
-- have no observable chunk boundaries, and rows written before this migration
-- predate the measurement. Durations only — rates are derived by readers, so
-- stored numbers can never contradict the token counts they were computed
-- from.
ALTER TABLE agent_run_steps ADD COLUMN stream_open_ms INTEGER;
ALTER TABLE agent_run_steps ADD COLUMN first_token_ms INTEGER;
ALTER TABLE agent_run_steps ADD COLUMN stream_decode_ms INTEGER;
ALTER TABLE agent_run_steps ADD COLUMN reasoning_decode_ms INTEGER;
ALTER TABLE agent_run_steps ADD COLUMN content_decode_ms INTEGER;
