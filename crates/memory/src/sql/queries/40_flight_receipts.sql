-- Named SQL blocks for Flight Recorder receipts and their six child tables
-- (tool calls, approvals, verifications, files, events, skills), including
-- retention pruning.
-- name: upsert_flight_receipt
INSERT INTO agent_flight_receipts (
    receipt_id, kind, run_id, session_id, thread_id, route_mode, requested_agent,
    selected_agent, status, outcome_reason, channel, user_id, model, trigger,
    workspace_path, branch_name, base_revision, head_revision,
    started_at, finished_at, duration_ms,
    total_tool_calls, verification_count, verification_failed_count,
    approval_count, approval_denied_count, changed_file_count, changes_diff, final_response,
    final_reasoning,
    error, summary, prompt_tokens, completion_tokens, total_tokens, metadata_json,
    created_at, updated_at
) VALUES (
    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
    ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29,
    ?30, ?31, ?32, ?33, ?34, ?35, ?36, ?37, ?38
)
ON CONFLICT(receipt_id) DO UPDATE SET
    thread_id = excluded.thread_id,
    route_mode = excluded.route_mode,
    requested_agent = excluded.requested_agent,
    selected_agent = excluded.selected_agent,
    status = excluded.status,
    outcome_reason = excluded.outcome_reason,
    channel = excluded.channel,
    user_id = excluded.user_id,
    model = excluded.model,
    trigger = excluded.trigger,
    workspace_path = excluded.workspace_path,
    branch_name = excluded.branch_name,
    base_revision = excluded.base_revision,
    head_revision = excluded.head_revision,
    started_at = excluded.started_at,
    finished_at = excluded.finished_at,
    duration_ms = excluded.duration_ms,
    total_tool_calls = excluded.total_tool_calls,
    verification_count = excluded.verification_count,
    verification_failed_count = excluded.verification_failed_count,
    approval_count = excluded.approval_count,
    approval_denied_count = excluded.approval_denied_count,
    changed_file_count = excluded.changed_file_count,
    changes_diff = excluded.changes_diff,
    final_response = excluded.final_response,
    final_reasoning = excluded.final_reasoning,
    error = excluded.error,
    summary = excluded.summary,
    prompt_tokens = excluded.prompt_tokens,
    completion_tokens = excluded.completion_tokens,
    total_tokens = excluded.total_tokens,
    metadata_json = excluded.metadata_json,
    updated_at = excluded.updated_at
-- name: delete_flight_receipt_tool_calls_beyond
-- The terminal finalize's end-state authority for length: rows at or past
-- the receipt's new row count are stale and go; checked rows stay.
DELETE FROM agent_flight_tool_calls
WHERE receipt_id = ?1 AND ordinal >= ?2
-- name: delete_flight_receipt_verifications_beyond
DELETE FROM agent_flight_verifications
WHERE receipt_id = ?1 AND ordinal >= ?2
-- name: delete_flight_receipt_files_beyond
DELETE FROM agent_flight_files
WHERE receipt_id = ?1 AND ordinal >= ?2
-- name: delete_flight_receipt_events_beyond
DELETE FROM agent_flight_events
WHERE receipt_id = ?1 AND ordinal >= ?2
-- name: delete_flight_receipt_skills_beyond
DELETE FROM agent_flight_skills
WHERE receipt_id = ?1 AND ordinal >= ?2
-- name: get_flight_receipt
SELECT receipt_id, kind, run_id, session_id, status, outcome_reason, channel,
       thread_id, route_mode, requested_agent, selected_agent,
       user_id, model, trigger, workspace_path, branch_name,
       base_revision, head_revision, started_at, finished_at, duration_ms,
       total_tool_calls, verification_count, verification_failed_count,
       approval_count, approval_denied_count, changed_file_count, changes_diff, final_response,
       final_reasoning,
       error, summary, prompt_tokens, completion_tokens, total_tokens,
       metadata_json, created_at, updated_at
FROM agent_flight_receipts
WHERE receipt_id = ?1
-- name: list_flight_receipts
-- Same column order as `get_flight_receipt` (the shared positional mapper),
-- except `changes_diff` is fetched as NULL: it is a detail-only blob (capped
-- at 512 KiB per row) that no list consumer reads — the desktop loads it via
-- the single-receipt endpoint, the CLI prints id/kind/status/updated_at, and
-- benchmark scoring reads `final_response` (kept) plus child rows. Fetching
-- it here made every list page drag O(limit × 512 KiB) through the pool.
SELECT receipt_id, kind, run_id, session_id, status, outcome_reason, channel,
       thread_id, route_mode, requested_agent, selected_agent,
       user_id, model, trigger, workspace_path, branch_name,
       base_revision, head_revision, started_at, finished_at, duration_ms,
       total_tool_calls, verification_count, verification_failed_count,
       approval_count, approval_denied_count, changed_file_count,
       NULL AS changes_diff, final_response, final_reasoning,
       error, summary, prompt_tokens, completion_tokens, total_tokens,
       metadata_json, created_at, updated_at
FROM agent_flight_receipts
WHERE (?1 IS NULL OR session_id = ?1)
  AND (?2 IS NULL OR thread_id = ?2)
  AND (?3 IS NULL OR route_mode = ?3)
  AND (?4 IS NULL OR selected_agent = ?4)
  AND (?5 IS NULL OR kind = ?5)
  AND (?6 IS NULL OR status = ?6)
ORDER BY updated_at DESC
LIMIT ?7
-- name: prune_flight_receipts
-- Keep the newest `keep` receipts for one session; the rest are deleted (the
-- six child tables cascade via their ON DELETE CASCADE foreign keys, and
-- benchmark_task_runs.receipt_id is ON DELETE SET NULL, so nothing is
-- orphaned). Deterministic tiebreak on receipt_id for equal updated_at.
DELETE FROM agent_flight_receipts
WHERE session_id = ?1
  AND receipt_id NOT IN (
      SELECT receipt_id FROM agent_flight_receipts
      WHERE session_id = ?1
      ORDER BY updated_at DESC, receipt_id DESC
      LIMIT ?2
  )
-- name: read_flight_receipt_tool_calls
SELECT receipt_id, ordinal, iteration, tool_name, arguments_json, result_text,
       success, started_at, finished_at
FROM agent_flight_tool_calls
WHERE receipt_id = ?1
ORDER BY ordinal
-- name: read_flight_receipt_approvals
SELECT receipt_id, approval_id, command, reason, status, requested_at,
       resolved_at, resolved_by, latency_ms
FROM agent_flight_command_approvals
WHERE receipt_id = ?1
ORDER BY requested_at
-- name: read_flight_receipt_verifications
SELECT receipt_id, ordinal, command, success, exit_code, output, executed_at
FROM agent_flight_verifications
WHERE receipt_id = ?1
ORDER BY ordinal
-- name: read_flight_receipt_files
SELECT receipt_id, ordinal, path, change_kind
FROM agent_flight_files
WHERE receipt_id = ?1
ORDER BY ordinal
-- name: read_flight_receipt_events
SELECT receipt_id, ordinal, event_id, name, iteration, message, payload_json, created_at
FROM agent_flight_events
WHERE receipt_id = ?1
ORDER BY ordinal
-- name: read_flight_receipt_skills
SELECT receipt_id, ordinal, skill_name, package_hash, scope, activated_at
FROM agent_flight_skills
WHERE receipt_id = ?1
ORDER BY ordinal
-- name: read_flight_receipt_tool_calls_for_receipts
SELECT receipt_id, ordinal, iteration, tool_name, arguments_json, result_text,
       success, started_at, finished_at
FROM agent_flight_tool_calls
WHERE receipt_id IN ({in_clause})
ORDER BY receipt_id, ordinal
-- name: read_flight_receipt_approvals_for_receipts
SELECT receipt_id, approval_id, command, reason, status, requested_at,
       resolved_at, resolved_by, latency_ms
FROM agent_flight_command_approvals
WHERE receipt_id IN ({in_clause})
ORDER BY receipt_id, requested_at
-- name: read_flight_receipt_verifications_for_receipts
SELECT receipt_id, ordinal, command, success, exit_code, output, executed_at
FROM agent_flight_verifications
WHERE receipt_id IN ({in_clause})
ORDER BY receipt_id, ordinal
-- name: read_flight_receipt_files_for_receipts
SELECT receipt_id, ordinal, path, change_kind
FROM agent_flight_files
WHERE receipt_id IN ({in_clause})
ORDER BY receipt_id, ordinal
-- name: read_flight_receipt_events_for_receipts
SELECT receipt_id, ordinal, event_id, name, iteration, message, payload_json, created_at
FROM agent_flight_events
WHERE receipt_id IN ({in_clause})
ORDER BY receipt_id, ordinal
-- name: read_flight_receipt_skills_for_receipts
SELECT receipt_id, ordinal, skill_name, package_hash, scope, activated_at
FROM agent_flight_skills
WHERE receipt_id IN ({in_clause})
ORDER BY receipt_id, ordinal

-- name: upsert_flight_receipt_tool_call
INSERT INTO agent_flight_tool_calls (
    receipt_id, ordinal, iteration, tool_name, arguments_json, result_text,
    success, started_at, finished_at
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
ON CONFLICT(receipt_id, ordinal) DO UPDATE SET
    iteration = excluded.iteration,
    tool_name = excluded.tool_name,
    arguments_json = excluded.arguments_json,
    result_text = excluded.result_text,
    success = excluded.success,
    started_at = excluded.started_at,
    finished_at = excluded.finished_at

-- name: max_flight_receipt_tool_call_ordinal
SELECT COALESCE(MAX(ordinal), -1) FROM agent_flight_tool_calls WHERE receipt_id = ?1

-- name: upsert_flight_receipt_approval
-- Approval rows re-observe with evolving status (pending → approved/denied),
-- so checkpoints upsert ALL of them; the key is (receipt_id, approval_id).
INSERT INTO agent_flight_command_approvals (
    receipt_id, approval_id, command, reason, status, requested_at,
    resolved_at, resolved_by, latency_ms
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
ON CONFLICT(receipt_id, approval_id) DO UPDATE SET
    command = excluded.command,
    reason = excluded.reason,
    status = excluded.status,
    requested_at = excluded.requested_at,
    resolved_at = excluded.resolved_at,
    resolved_by = excluded.resolved_by,
    latency_ms = excluded.latency_ms

-- name: upsert_flight_receipt_verification
INSERT INTO agent_flight_verifications (
    receipt_id, ordinal, command, success, exit_code, output, executed_at
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
ON CONFLICT(receipt_id, ordinal) DO UPDATE SET
    command = excluded.command,
    success = excluded.success,
    exit_code = excluded.exit_code,
    output = excluded.output,
    executed_at = excluded.executed_at

-- name: max_flight_receipt_verification_ordinal
SELECT COALESCE(MAX(ordinal), -1) FROM agent_flight_verifications WHERE receipt_id = ?1

-- name: upsert_flight_receipt_file
INSERT INTO agent_flight_files (
    receipt_id, ordinal, path, change_kind
) VALUES (?1, ?2, ?3, ?4)
ON CONFLICT(receipt_id, ordinal) DO UPDATE SET
    path = excluded.path,
    change_kind = excluded.change_kind

-- name: max_flight_receipt_file_ordinal
SELECT COALESCE(MAX(ordinal), -1) FROM agent_flight_files WHERE receipt_id = ?1

-- name: upsert_flight_receipt_event
INSERT INTO agent_flight_events (
    receipt_id, ordinal, event_id, name, iteration, message, payload_json, created_at
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
ON CONFLICT(receipt_id, ordinal) DO UPDATE SET
    event_id = excluded.event_id,
    name = excluded.name,
    iteration = excluded.iteration,
    message = excluded.message,
    payload_json = excluded.payload_json,
    created_at = excluded.created_at

-- name: max_flight_receipt_event_ordinal
SELECT COALESCE(MAX(ordinal), -1) FROM agent_flight_events WHERE receipt_id = ?1

-- name: upsert_flight_receipt_skill
INSERT INTO agent_flight_skills (
    receipt_id, ordinal, skill_name, package_hash, scope, activated_at
) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
ON CONFLICT(receipt_id, ordinal) DO UPDATE SET
    skill_name = excluded.skill_name,
    package_hash = excluded.package_hash,
    scope = excluded.scope,
    activated_at = excluded.activated_at

-- name: max_flight_receipt_skill_ordinal
SELECT COALESCE(MAX(ordinal), -1) FROM agent_flight_skills WHERE receipt_id = ?1
