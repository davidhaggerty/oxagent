-- v35 → v36: classify every compaction attempt by its trigger.
-- Pre-existing rows predate the
-- classification and stay 'unknown'.
ALTER TABLE agent_compressed_summaries ADD COLUMN reason TEXT NOT NULL DEFAULT 'unknown';
