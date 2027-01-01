-- Named SQL blocks for the benchmark catalog lifecycle: definitions, tasks,
-- runs + leases, task-runs, scorecards, and purge/reclaim.
-- name: upsert_benchmark
-- Version is server-authoritative on update: the ON CONFLICT branch bumps the
-- existing version by one (version = benchmarks.version + 1) and ignores the
-- caller-supplied value, so an edit-in-place always advances the version and
-- the client never authors version numbers. A first INSERT keeps the caller's
-- value (1 for scaffolds/templates).
INSERT INTO benchmarks (benchmark_id, name, description, cell_concurrency, version, created_at, updated_at)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
ON CONFLICT(benchmark_id) DO UPDATE SET
    name = excluded.name,
    description = excluded.description,
    cell_concurrency = excluded.cell_concurrency,
    version = benchmarks.version + 1,
    updated_at = excluded.updated_at
-- name: benchmark_has_runs
SELECT 1 FROM benchmark_runs WHERE benchmark_id = ?1 LIMIT 1
-- name: benchmark_exists
-- A definition is a run's FK parent, so deleting it cascades the run row away
-- mid-flight. Probed inside a run persist to report that cause instead of a bare
-- `FOREIGN KEY constraint failed`.
SELECT 1 FROM benchmarks WHERE benchmark_id = ?1 LIMIT 1
-- name: benchmark_run_benchmark_ids
-- Every benchmark_id that has at least one run, anywhere in the table (not just
-- the windowed query). Drives the exact has_runs map the UI uses to lock edited
-- definitions: a single SELECT DISTINCT beats N per-benchmark probes.
SELECT DISTINCT benchmark_id FROM benchmark_runs
-- name: benchmark_template_installed
SELECT 1 FROM benchmark_template_installs WHERE template_id = ?1 LIMIT 1
-- name: mark_benchmark_template_installed
INSERT INTO benchmark_template_installs (template_id, installed_at)
VALUES (?1, ?2)
ON CONFLICT(template_id) DO NOTHING
-- name: delete_benchmark_tasks
DELETE FROM benchmark_tasks WHERE benchmark_id = ?1
-- name: insert_benchmark_task
INSERT INTO benchmark_tasks (
    task_id, benchmark_id, ordinal, name, description, prompt, fixture_kind,
    fixture_ref, allowed_tools_json, allowed_skills_json, verification_commands_json,
    scoring_rules_json, max_iterations, timeout_seconds, protected_paths_json,
    command_policy_json, network_policy_json, attachments_json,
    allow_tools_on_image_turns, harness_features_json, created_at, updated_at,
    render_check_json, additional_write_roots_json, turn_text_char_cap
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)
-- name: list_benchmarks
SELECT benchmark_id, name, description, cell_concurrency, version, created_at, updated_at
FROM benchmarks
ORDER BY updated_at DESC
-- name: get_benchmark
SELECT benchmark_id, name, description, cell_concurrency, version, created_at, updated_at
FROM benchmarks
WHERE benchmark_id = ?1
-- name: read_benchmark_tasks
SELECT task_id, benchmark_id, ordinal, name, description, prompt, fixture_kind,
       fixture_ref, allowed_tools_json, allowed_skills_json, verification_commands_json,
       scoring_rules_json, max_iterations, timeout_seconds, protected_paths_json,
       command_policy_json, network_policy_json, attachments_json,
       allow_tools_on_image_turns, harness_features_json, created_at, updated_at,
       render_check_json, additional_write_roots_json, turn_text_char_cap
FROM benchmark_tasks
WHERE benchmark_id = ?1
ORDER BY ordinal
-- name: read_benchmark_tasks_for_benchmarks
-- Grouped sibling of `read_benchmark_tasks`: every task for every benchmark
-- id in the IN list in one round-trip (`in_clause` expands to ?1..?n).
-- Ordered by benchmark_id, ordinal so per-benchmark grouping in Rust
-- preserves the ordinal order.
SELECT task_id, benchmark_id, ordinal, name, description, prompt, fixture_kind,
       fixture_ref, allowed_tools_json, allowed_skills_json, verification_commands_json,
       scoring_rules_json, max_iterations, timeout_seconds, protected_paths_json,
       command_policy_json, network_policy_json, attachments_json,
       allow_tools_on_image_turns, harness_features_json, created_at, updated_at,
       render_check_json, additional_write_roots_json, turn_text_char_cap
FROM benchmark_tasks
WHERE benchmark_id IN ({in_clause})
ORDER BY benchmark_id, ordinal
-- name: upsert_benchmark_run
INSERT INTO benchmark_runs (
    run_id, benchmark_id, status, target_agents_json, started_at, finished_at,
    score, passed, failed, metadata_json, created_at, updated_at, label, definition_version
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
ON CONFLICT(run_id) DO UPDATE SET
    status = excluded.status,
    target_agents_json = excluded.target_agents_json,
    finished_at = excluded.finished_at,
    score = excluded.score,
    passed = excluded.passed,
    failed = excluded.failed,
    metadata_json = excluded.metadata_json,
    updated_at = excluded.updated_at,
    label = excluded.label,
    definition_version = excluded.definition_version
-- name: delete_benchmark_task_runs
DELETE FROM benchmark_task_runs WHERE run_id = ?1
-- name: delete_benchmark_task_run
-- Drop ONE cell so a retry can re-execute it in place. The runner's resume path
-- skips every `(task_id, target_agent)` already present in
-- `benchmark_task_runs`, so the cell has to leave the table first. Scoped by
-- run_id as well: a stale task_run_id from another run must never delete here.
DELETE FROM benchmark_task_runs WHERE run_id = ?1 AND task_run_id = ?2
-- name: delete_benchmark_cell_sessions
-- Delete one benchmark cell's sessions: the cell's own session
-- (`benchmark-task:<run_id>:<target ordinal>:<task ordinal>`) plus any `:s<k>`
-- sample sessions it created. `?1` = that cell id, `?2` = `<cell id>:s*`.
-- A retry must start from a clean transcript: the addressing is deterministic,
-- so the failed attempt's history would otherwise be the retried cell's opening
-- context. GLOB (not LIKE) so the constant prefix seeks the sessions PK index;
-- run ids are UUIDs and ordinals are numeric, so the pattern cannot reach an
-- operator session.
DELETE FROM sessions WHERE id = ?1 OR id GLOB ?2
-- name: insert_benchmark_task_run
INSERT INTO benchmark_task_runs (
    task_run_id, run_id, task_id, target_agent, requested_agent, selected_agent,
    model, provider_type, receipt_id, status, score, passed, duration_ms,
    tool_call_count, disallowed_tool_attempt_count, verification_count,
    verification_failed_count, changed_file_count, failure_reason, failure_category,
    prompt_tokens, completion_tokens, total_tokens,
    cached_input_tokens, cache_write_tokens, cache_miss_tokens, cache_breakdown_calls,
    estimated_cost_usd, pricing_revision, scoring_details_json,
    created_at, updated_at, review_state, review_note, reviewed_at
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32, ?33, ?34, ?35)
-- name: update_benchmark_task_review
UPDATE benchmark_task_runs
SET review_state = ?3,
    review_note = ?4,
    reviewed_at = ?5,
    status = ?6,
    score = ?7,
    passed = ?8,
    failure_reason = ?9,
    failure_category = NULL,
    updated_at = ?10
WHERE run_id = ?1 AND task_run_id = ?2
-- name: get_benchmark_run
SELECT run_id, benchmark_id, status, target_agents_json, started_at, finished_at,
       score, passed, failed, metadata_json, created_at, updated_at, label, definition_version
FROM benchmark_runs
WHERE run_id = ?1
-- name: list_benchmark_runs
SELECT r.run_id, r.benchmark_id, r.status, r.target_agents_json, r.started_at,
       r.finished_at, r.score, r.passed, r.failed, r.metadata_json, r.created_at, r.updated_at, r.label, r.definition_version
FROM benchmark_runs r
WHERE (?1 IS NULL OR r.benchmark_id = ?1)
  AND (?2 IS NULL OR EXISTS (
      SELECT 1 FROM benchmark_task_runs tr
      WHERE tr.run_id = r.run_id AND tr.target_agent = ?2
  ))
  AND (?3 IS NULL OR r.status = ?3)
-- run_id is the stable tiebreaker so OFFSET pagination is deterministic: runs
-- sharing an updated_at can't drift between pages. Paired with the covering
-- idx_benchmark_runs_updated (updated_at DESC, run_id) added in schema v35.
ORDER BY r.updated_at DESC, r.run_id
LIMIT ?4
OFFSET ?5
-- name: read_benchmark_task_runs
SELECT task_run_id, run_id, task_id, target_agent, requested_agent, selected_agent,
       model, provider_type, receipt_id, status, score, passed, duration_ms,
       tool_call_count, disallowed_tool_attempt_count, verification_count,
       verification_failed_count, changed_file_count, failure_reason, failure_category,
       prompt_tokens, completion_tokens, total_tokens,
       cached_input_tokens, cache_write_tokens, cache_miss_tokens, cache_breakdown_calls,
       estimated_cost_usd, pricing_revision, scoring_details_json,
       created_at, updated_at, review_state, review_note, reviewed_at
FROM benchmark_task_runs
WHERE run_id = ?1
ORDER BY target_agent, task_id
-- name: read_benchmark_task_runs_for_runs
SELECT task_run_id, run_id, task_id, target_agent, requested_agent, selected_agent,
       model, provider_type, receipt_id, status, score, passed, duration_ms,
       tool_call_count, disallowed_tool_attempt_count, verification_count,
       verification_failed_count, changed_file_count, failure_reason, failure_category,
       prompt_tokens, completion_tokens, total_tokens,
       cached_input_tokens, cache_write_tokens, cache_miss_tokens, cache_breakdown_calls,
       estimated_cost_usd, pricing_revision, scoring_details_json,
       created_at, updated_at, review_state, review_note, reviewed_at
FROM benchmark_task_runs
WHERE run_id IN ({in_clause})
ORDER BY run_id, target_agent, task_id
-- name: upsert_benchmark_scorecard
INSERT INTO benchmark_scorecards (
    scorecard_id, run_id, format, content, summary_json, created_at, updated_at
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
ON CONFLICT(run_id, format) DO UPDATE SET
    scorecard_id = excluded.scorecard_id,
    content = excluded.content,
    summary_json = excluded.summary_json,
    updated_at = excluded.updated_at
-- name: get_benchmark_scorecard
SELECT scorecard_id, run_id, format, content, summary_json, created_at, updated_at
FROM benchmark_scorecards
WHERE run_id = ?1 AND format = ?2
-- name: purge_benchmark
DELETE FROM benchmarks WHERE benchmark_id = ?1
-- name: purge_benchmark_run
DELETE FROM benchmark_runs WHERE run_id = ?1
-- name: purge_benchmark_scorecard
DELETE FROM benchmark_scorecards WHERE run_id = ?1
-- name: purge_benchmark_scorecards_by_benchmark
DELETE FROM benchmark_scorecards
WHERE run_id IN (SELECT run_id FROM benchmark_runs WHERE benchmark_id = ?1)
-- name: purge_benchmark_task_runs_by_benchmark
DELETE FROM benchmark_task_runs
WHERE run_id IN (SELECT run_id FROM benchmark_runs WHERE benchmark_id = ?1)
-- name: purge_benchmark_runs_by_benchmark
DELETE FROM benchmark_runs WHERE benchmark_id = ?1
-- name: terminal_benchmark_runs_before
-- Terminal runs (never queued/running — crash recovery re-queues those)
-- whose last update precedes the cutoff, oldest first: the bulk-purge
-- candidate list behind `oxagent benchmark purge --older-than-days` and the
-- automatic benchmark_runs_days retention sweep. updated_at is NOT NULL and
-- restamped at the terminal transition, so it is the honest age signal;
-- RFC3339 string compare matches the table's established ordering semantics.
-- Labeled runs are exempt: a label is operator curation ("keep this one"),
-- and the automatic sweep must never silently delete a run the operator
-- named (ledger C5-C). An operator who truly wants a labeled run gone uses
-- explicit delete-run.
SELECT run_id, benchmark_id FROM benchmark_runs
WHERE status IN ('complete', 'partial', 'failed', 'cancelled')
  AND updated_at < ?1
  AND COALESCE(label, '') = ''
ORDER BY updated_at ASC
-- name: terminal_benchmark_runs_beyond_keep
-- Count-based retention window: every terminal run EXCEPT each benchmark's
-- `keep` newest (PARTITION BY benchmark_id, recency DESC), oldest first for
-- deterministic purge order. The per-definition partition is the honest
-- window — "keep the latest N measurements of EACH benchmark" — so a busy
-- definition can never age out a quiet one's only history. Never selects
-- queued/running rows (crash recovery re-queues those). Labeled runs are
-- exempt AND do not consume keep slots (filtered inside the partition), so
-- the window reads "the N newest unlabeled runs plus everything the
-- operator named" (ledger C5-C).
SELECT run_id, benchmark_id FROM (
    SELECT run_id, benchmark_id, updated_at,
           ROW_NUMBER() OVER (
               PARTITION BY benchmark_id
               ORDER BY updated_at DESC, run_id DESC
           ) AS recency
    FROM benchmark_runs
    WHERE status IN ('complete', 'partial', 'failed', 'cancelled')
      AND COALESCE(label, '') = ''
)
WHERE recency > ?1
ORDER BY updated_at ASC, run_id ASC
-- name: benchmark_run_ids_by_benchmark
SELECT run_id FROM benchmark_runs WHERE benchmark_id = ?1
-- name: purge_benchmark_hidden_sessions
-- Delete the runner's hidden sessions for one benchmark run: the run session
-- (`benchmark:<run_id>`) and its cell sessions (`benchmark-task:<run_id>:…`).
-- `?1` = `benchmark:<run_id>`, `?2` = `benchmark-task:<run_id>:*`. Every
-- sessions(id) FK is ON DELETE CASCADE, so messages, agent_runs, and flight
-- receipts (with their `changes_diff` blobs) are reclaimed with them. Run ids
-- are UUIDs, so the `*` suffix cannot match an operator session. GLOB (not
-- LIKE) so the constant prefix can seek the sessions PK index instead of
-- scanning the whole table — LIKE is case-insensitive and cannot use the
-- BINARY PK.
DELETE FROM sessions WHERE id = ?1 OR id GLOB ?2
-- name: claim_benchmark_lease
-- Atomically reserve a concurrency slot for `run_id`. The COUNT guard and the
-- INSERT run inside one BEGIN IMMEDIATE transaction, so two processes can
-- never both read the same live count and both insert. `?1` = run_id,
-- `?2` = now (acquired_at == heartbeat_at), `?3` = expires_at, `?4` = the
-- concurrency ceiling (max). A row is inserted only if the number of leases
-- whose `expires_at` is still in the future is below the ceiling. The caller
-- treats `changes() == 1` as a successful claim; 0 means no capacity.
INSERT INTO benchmark_run_leases (run_id, acquired_at, expires_at, heartbeat_at)
SELECT ?1, ?2, ?3, ?2
WHERE (SELECT COUNT(*) FROM benchmark_run_leases WHERE expires_at > ?2) < ?4
-- name: renew_benchmark_lease
-- Extend a lease's deadline and stamp the heartbeat. The caller treats
-- `changes() == 0` as "the slot was reaped out from under us" (the lease
-- expired and a later claim or sweep removed it) and must abort the run.
UPDATE benchmark_run_leases
SET expires_at = ?3, heartbeat_at = ?2
WHERE run_id = ?1
-- name: release_benchmark_lease
DELETE FROM benchmark_run_leases WHERE run_id = ?1
-- name: release_stale_benchmark_lease
-- Recovery's conditioned release: drop the lease only when it was acquired
-- BEFORE the sweep began (`?2`). A lease acquired after that instant was
-- claimed by a live worker while the sweep walked the queue — deleting it
-- would steal the run mid-cell (its heartbeat would find no row and cancel).
-- Same string-comparison basis as `list_live_benchmark_lease_run_ids`.
DELETE FROM benchmark_run_leases WHERE run_id = ?1 AND acquired_at < ?2
-- name: reap_expired_benchmark_leases
DELETE FROM benchmark_run_leases WHERE expires_at <= ?1
-- name: count_live_benchmark_leases
SELECT COUNT(*) FROM benchmark_run_leases WHERE expires_at > ?1
-- name: list_live_benchmark_lease_run_ids
-- Run ids whose lease deadline is still in the future. The abandon-recovery
-- sweep uses this as the liveness signal: a run with a live lease is being
-- heartbeated by a live process, so it must never be reaped no matter how
-- stale its `updated_at` looks (a single task cell can run up to its own
-- `timeout_seconds` without stamping progress).
SELECT run_id FROM benchmark_run_leases WHERE expires_at > ?1

-- name: link_benchmark_run_ablation
-- Stamp a seeded run's ablation group + arm (B2). The columns pair runs for
-- the delta statistics; arm levers ride the run's own metadata.
UPDATE benchmark_runs
SET ablation_group_id = ?2, arm_name = ?3, updated_at = ?4
WHERE run_id = ?1

-- name: list_benchmark_runs_in_ablation_group
-- Group membership in arm-name order — the deterministic arm order
-- `ablation_pair` resolves a baseline against.
SELECT run_id, arm_name FROM benchmark_runs
WHERE ablation_group_id = ?1
ORDER BY arm_name
