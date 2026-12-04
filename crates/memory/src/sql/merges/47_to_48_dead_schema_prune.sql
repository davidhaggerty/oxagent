ALTER TABLE sessions DROP COLUMN user_id;
         ALTER TABLE sessions ADD COLUMN hidden INTEGER GENERATED ALWAYS AS (COALESCE(json_extract(metadata_json, '$."oxagent.hidden"') = 1, 0)) VIRTUAL;
         DROP INDEX IF EXISTS idx_sessions_updated_at;
         CREATE INDEX IF NOT EXISTS idx_sessions_updated_id ON sessions(updated_at DESC, id);
         CREATE INDEX IF NOT EXISTS idx_sessions_parent_session_id ON sessions(parent_session_id);
         DROP INDEX IF EXISTS idx_agent_summaries_run_id;
         ALTER TABLE agent_compressed_summaries DROP COLUMN run_id;
         ALTER TABLE agent_flight_receipts DROP COLUMN project_root;
         ALTER TABLE agent_run_steps DROP COLUMN raw_usage_json;
         CREATE INDEX IF NOT EXISTS idx_agent_flight_receipts_updated ON agent_flight_receipts(updated_at DESC)
