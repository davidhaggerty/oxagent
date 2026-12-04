-- Named SQL blocks for the durable compaction cursor: append-only context
-- checkpoints with retained tails.
-- name: insert_context_checkpoint
INSERT INTO context_checkpoints (
    checkpoint_id,
    session_id,
    source_message_count,
    summary,
    retained_tail_json,
    details_json,
    tokens_before,
    model_context_window,
    created_at
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)

-- name: read_latest_context_checkpoint
SELECT checkpoint_id, session_id, source_message_count, summary,
       retained_tail_json, details_json, tokens_before,
       model_context_window, created_at
FROM context_checkpoints
WHERE session_id = ?1
ORDER BY created_at DESC, rowid DESC
LIMIT 1

-- name: read_history_after
-- Column list mirrors `read_messages` exactly (including reasoning_ms, held,
-- and origin) — the
-- shared positional row mapper reads all 12 columns, and a missing trailing
-- column would be silently swallowed as None by its `.ok()` reads (the v47
-- drift this fixed). The drift-guard test asserts the lists stay identical.
SELECT id, role, content, timestamp, tool_calls_json, tool_results_json,
       attachments_json, tool_call_id, model, reasoning_content, reasoning_ms,
       held, origin
FROM messages
WHERE session_id = ?1
ORDER BY id
LIMIT -1 OFFSET ?2

-- name: prune_context_checkpoints
-- Retention: keep only the newest `keep` checkpoints per session. Only the
-- latest is ever read (`read_latest_context_checkpoint`); the rest are dead
-- weight that grows without bound (a single chatty session accumulated 13
-- rows / 1.1 MB on the live DB). Deletes by the composite ordering index.
DELETE FROM context_checkpoints
WHERE session_id = ?1
  AND checkpoint_id NOT IN (
      SELECT checkpoint_id FROM context_checkpoints
      WHERE session_id = ?1
      ORDER BY created_at DESC, rowid DESC
      LIMIT ?2
  )
