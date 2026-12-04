-- Named SQL blocks for OxLoop run audit: agent_runs rows + steps, events,
-- command approvals, compressed summaries, and consult-run listings.
-- name: record_agent_run
INSERT INTO agent_runs (
    run_id, session_id, channel, user_id, model, thread_id, route_mode,
    requested_agent, selected_agent, status, started_at, finished_at,
    final_response, final_reasoning, error, total_tool_calls, prompt_tokens,
    completion_tokens, total_tokens, reported_reasoning_tokens,
    reasoning_tokens_complete, estimated_reasoning_tokens, usage_source,
    provider_attempts, provider_retry_count, provider_attempts_complete,
    cached_input_tokens, cache_write_tokens,
    cache_miss_tokens, cache_breakdown_calls,
    prompt_section_sizes_json, tool_surface_bytes,
    reasoning_effort, thinking_style, harness_snapshot_id, final_message_id
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32, ?33, ?34, ?35, ?36)
ON CONFLICT(run_id) DO UPDATE SET
    thread_id = excluded.thread_id,
    route_mode = excluded.route_mode,
    requested_agent = excluded.requested_agent,
    selected_agent = excluded.selected_agent,
    status = excluded.status,
    finished_at = excluded.finished_at,
    final_response = excluded.final_response,
    final_reasoning = excluded.final_reasoning,
    error = excluded.error,
    total_tool_calls = excluded.total_tool_calls,
    prompt_tokens = excluded.prompt_tokens,
    completion_tokens = excluded.completion_tokens,
    total_tokens = excluded.total_tokens,
    reported_reasoning_tokens = excluded.reported_reasoning_tokens,
    reasoning_tokens_complete = excluded.reasoning_tokens_complete,
    estimated_reasoning_tokens = excluded.estimated_reasoning_tokens,
    usage_source = excluded.usage_source,
    provider_attempts = excluded.provider_attempts,
    provider_retry_count = excluded.provider_retry_count,
    provider_attempts_complete = excluded.provider_attempts_complete,
    cached_input_tokens = excluded.cached_input_tokens,
    cache_write_tokens = excluded.cache_write_tokens,
    cache_miss_tokens = excluded.cache_miss_tokens,
    cache_breakdown_calls = excluded.cache_breakdown_calls,
    prompt_section_sizes_json = excluded.prompt_section_sizes_json,
    tool_surface_bytes = COALESCE(excluded.tool_surface_bytes, agent_runs.tool_surface_bytes),
    reasoning_effort = excluded.reasoning_effort,
    thinking_style = excluded.thinking_style,
    harness_snapshot_id = COALESCE(excluded.harness_snapshot_id, agent_runs.harness_snapshot_id),
    final_message_id = excluded.final_message_id
-- name: delete_agent_run_steps
DELETE FROM agent_run_steps WHERE run_id = ?1
-- name: list_agent_runs
SELECT run_id, session_id, channel, user_id, model, status, started_at,
       finished_at, final_response, final_reasoning, error, total_tool_calls,
       prompt_tokens, completion_tokens, total_tokens,
       reported_reasoning_tokens, reasoning_tokens_complete,
       estimated_reasoning_tokens, usage_source, provider_attempts,
       provider_retry_count, provider_attempts_complete,
       thread_id, route_mode,
       requested_agent, selected_agent,
       cached_input_tokens, cache_write_tokens,
       cache_miss_tokens, cache_breakdown_calls,
               reasoning_effort, thinking_style, harness_snapshot_id,
               final_message_id, prompt_section_sizes_json, tool_surface_bytes
       FROM agent_runs
       WHERE session_id = ?1
ORDER BY started_at DESC
LIMIT ?2
-- name: session_run_usage_by_model
-- SQL-side usage aggregates (F-DP-33): the /stats + Context float surfaces
-- summed full run rows in Rust under a 10,000-row materialization guard;
-- grouped server-side they move group counts, not rows. Token columns are
-- NOT NULL DEFAULT 0, so each group's SUM is a plain integer.
SELECT model,
       COUNT(*) AS runs,
       SUM(prompt_tokens) AS prompt_tokens,
       SUM(completion_tokens) AS completion_tokens,
       SUM(total_tokens) AS total_tokens,
       SUM(cached_input_tokens) AS cached_input_tokens,
       SUM(cache_write_tokens) AS cache_write_tokens,
       SUM(cache_miss_tokens) AS cache_miss_tokens,
       SUM(cache_breakdown_calls) AS cache_breakdown_calls,
       SUM(total_tool_calls) AS tool_calls
FROM agent_runs
WHERE session_id = ?1
GROUP BY model
-- name: session_decode_totals
-- Coverage-gated decode-throughput inputs for one session's /stats (and the
-- Context float's usage line): Σ completion tokens over Σ measured decode
-- window, plus the counts that keep the rate honest. A step joins the cohort
-- only when it carried a POSITIVE decode window AND its usage was actually
-- reported (`usage_source != 'unknown'`): a provider that never sends the
-- terminal usage chunk persists a real window with a zero token count, and a
-- zero numerator over a real window is a fabricated speed, not a slow one. A
-- zero-length window has no throughput meaning, a whole-turn response carries
-- NULL windows, and a pre-v83 row predates the columns; all three are
-- unmeasured, never instant.
-- `steps` is the coverage denominator so a rate can name how much of the
-- session it covers. `usage_less_steps` counts the steps that measured a
-- window but whose usage was never counted — the surface names THAT absence
-- ("provider reported no usage") instead of claiming no window was measured.
-- The token count is the STEP's completion_tokens (the numerator of the window
-- it was measured against), which is also what runtime::analytics folds — one
-- definition, so the two tok/s figures agree.
SELECT COUNT(*) AS steps,
       COALESCE(SUM(CASE WHEN agent_run_steps.stream_decode_ms > 0 AND agent_run_steps.usage_source != 'unknown' THEN 1 ELSE 0 END), 0) AS decode_steps,
       COALESCE(SUM(CASE WHEN agent_run_steps.stream_decode_ms > 0 AND agent_run_steps.usage_source != 'unknown' THEN agent_run_steps.stream_decode_ms ELSE 0 END), 0) AS decode_ms,
       COALESCE(SUM(CASE WHEN agent_run_steps.stream_decode_ms > 0 AND agent_run_steps.usage_source != 'unknown' THEN agent_run_steps.completion_tokens ELSE 0 END), 0) AS decode_tokens,
       COALESCE(SUM(CASE WHEN agent_run_steps.stream_decode_ms > 0 AND agent_run_steps.usage_source = 'unknown' THEN 1 ELSE 0 END), 0) AS usage_less_steps
FROM agent_run_steps
JOIN agent_runs ON agent_runs.run_id = agent_run_steps.run_id
WHERE agent_runs.session_id = ?1
-- name: session_run_counts_by_status
SELECT status, COUNT(*) AS runs
FROM agent_runs
WHERE session_id = ?1
GROUP BY status
-- name: session_consult_token_sums
-- The consult bill as three integers (run count + prompt/completion sums) —
-- same projection as list_consult_runs without the row materialization.
SELECT COUNT(*) AS consults,
       COALESCE(SUM(ar.prompt_tokens), 0) AS prompt_tokens,
       COALESCE(SUM(ar.completion_tokens), 0) AS completion_tokens
FROM agent_runs ar
JOIN sessions s ON s.id = ar.session_id
WHERE s.parent_session_id = ?1
  AND ar.channel = 'consult'
-- name: list_consult_runs
-- Consult runs for a Small Brain's (parent) session: every Big-Brain run with
-- channel 'consult' on a child session linked back through
-- sessions.parent_session_id. Column order must match agent_run_row_mapper
-- (the same SELECT shape as list_agent_runs — 35 positional columns).
SELECT ar.run_id, ar.session_id, ar.channel, ar.user_id, ar.model, ar.status,
       ar.started_at, ar.finished_at, ar.final_response, ar.final_reasoning,
       ar.error, ar.total_tool_calls, ar.prompt_tokens, ar.completion_tokens,
       ar.total_tokens, ar.reported_reasoning_tokens,
       ar.reasoning_tokens_complete, ar.estimated_reasoning_tokens,
       ar.usage_source, ar.provider_attempts, ar.provider_retry_count,
       ar.provider_attempts_complete, ar.thread_id, ar.route_mode,
       ar.requested_agent, ar.selected_agent,
       ar.cached_input_tokens, ar.cache_write_tokens,
       ar.cache_miss_tokens, ar.cache_breakdown_calls,
       ar.reasoning_effort, ar.thinking_style, ar.harness_snapshot_id,
       ar.final_message_id, ar.prompt_section_sizes_json, ar.tool_surface_bytes
FROM agent_runs ar
JOIN sessions s ON s.id = ar.session_id
WHERE s.parent_session_id = ?1
  AND ar.channel = 'consult'
ORDER BY ar.started_at DESC
LIMIT ?2
-- name: list_all_agent_runs
SELECT run_id, session_id, channel, user_id, model, status, started_at,
       finished_at, final_response, final_reasoning, error, total_tool_calls,
       prompt_tokens, completion_tokens, total_tokens,
       reported_reasoning_tokens, reasoning_tokens_complete,
       estimated_reasoning_tokens, usage_source, provider_attempts,
       provider_retry_count, provider_attempts_complete,
       thread_id, route_mode,
       requested_agent, selected_agent,
       cached_input_tokens, cache_write_tokens,
       cache_miss_tokens, cache_breakdown_calls,
               reasoning_effort, thinking_style, harness_snapshot_id,
               final_message_id, prompt_section_sizes_json, tool_surface_bytes
       FROM agent_runs
       ORDER BY started_at DESC
       LIMIT ?1
-- name: select_agent_run
SELECT run_id, session_id, channel, user_id, model, status, started_at,
       finished_at, final_response, final_reasoning, error, total_tool_calls,
       prompt_tokens, completion_tokens, total_tokens,
       reported_reasoning_tokens, reasoning_tokens_complete,
       estimated_reasoning_tokens, usage_source, provider_attempts,
       provider_retry_count, provider_attempts_complete,
       thread_id, route_mode,
       requested_agent, selected_agent,
       cached_input_tokens, cache_write_tokens,
       cache_miss_tokens, cache_breakdown_calls,
               reasoning_effort, thinking_style, harness_snapshot_id,
               final_message_id, prompt_section_sizes_json, tool_surface_bytes
       FROM agent_runs
       WHERE run_id = ?1
-- name: record_agent_run_event
INSERT INTO agent_run_events (
    event_id, run_id, session_id, name, iteration, message, payload_json, created_at
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
ON CONFLICT(event_id) DO UPDATE SET
    message = excluded.message,
    payload_json = excluded.payload_json
-- name: upsert_agent_command_approval
INSERT INTO agent_command_approvals (
    id, session_id, run_id, tool_call_id, tool_name, command, reason,
    status, requested_at, resolved_at, resolved_by, arguments_json
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
ON CONFLICT(id) DO UPDATE SET
    status = excluded.status,
    resolved_at = excluded.resolved_at,
    resolved_by = excluded.resolved_by,
    arguments_json = excluded.arguments_json
-- name: resolve_agent_command_approval
UPDATE agent_command_approvals
SET status = ?1, resolved_at = ?2, resolved_by = ?3
WHERE session_id = ?4 AND id = ?5 AND status = 'pending'
-- name: finalize_orphaned_pending_approvals
-- Startup-recovery sweep for approval rows stranded `pending` forever. The
-- 30-min approval timeout lives in the broker's in-process poll loop, so when
-- the gateway restarts (or the driving run dies some other way) nothing ever
-- resolves the row: the live DB accumulated 8 such rows spanning weeks, every
-- one owned by a run recovery had already finalized. Runs AFTER
-- `recover_interrupted_agent_runs` — that sweep is unconditional, so by this
-- point no row of this database is `running` and every pending approval's
-- broker is gone. resolved_by names the sweep, not a human decision.
UPDATE agent_command_approvals
SET status = 'timed_out', resolved_at = ?1, resolved_by = 'startup_recovery'
WHERE status = 'pending'
-- name: finalize_pending_approvals_for_run
-- Resolve the approval rows still `pending` on ONE run — the targeted half of
-- the orphan sweep. Called when a run is known-dead by its owner (a consult
-- child hard-aborted at its deadline: the abort kills the broker's poll loop,
-- so nothing else would ever time the row out). Conditional on `pending`, so a
-- concurrent operator resolution always wins the race.
UPDATE agent_command_approvals
SET status = 'timed_out', resolved_at = ?1, resolved_by = ?2
WHERE run_id = ?3 AND status = 'pending'
-- name: finalize_orphaned_pending_approvals_of_terminal_runs
-- Mid-boot safety net for the invariant "no pending approval outlives its
-- run": resolve approvals whose owning agent_runs row is already terminal
-- (`running`/`blocked` are treated as possibly-alive — a live run's broker
-- poll is the authority there). The boot sweep only runs at startup; a run
-- that dies mid-boot while the gateway lives (consult deadline abort, operator
-- cancel racing the broker poll) otherwise leaves a forever-`pending` row no
-- process will ever resolve. resolved_by names the sweep, not a human
-- decision.
UPDATE agent_command_approvals
SET status = 'timed_out', resolved_at = ?1, resolved_by = 'zombie_sweep'
WHERE status = 'pending'
  AND run_id IN (
    SELECT run_id FROM agent_runs WHERE status NOT IN ('running', 'blocked')
  )
-- name: insert_agent_compressed_summary
INSERT INTO agent_compressed_summaries (
    summary_id, session_id, original_message_count,
    protected_message_count, summary, created_at, reason
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)

-- name: read_agent_compressed_summaries
SELECT summary_id, session_id, original_message_count,
       protected_message_count, summary, created_at, reason
FROM agent_compressed_summaries
WHERE session_id = ?1
ORDER BY created_at DESC
LIMIT ?2

-- name: prune_agent_compressed_summaries
-- Retention: keep only the newest `keep` summary rows per session. The read
-- surface (`/status` compaction analytics) shows the last 3; unbounded
-- append-only growth left 45 rows on the live DB with no reader beyond the
-- newest handful. Deletes by the (session_id, created_at DESC) index.
DELETE FROM agent_compressed_summaries
WHERE session_id = ?1
  AND summary_id NOT IN (
      SELECT summary_id FROM agent_compressed_summaries
      WHERE session_id = ?1
      ORDER BY created_at DESC
      LIMIT ?2
  )
-- name: benchmark_run_live_tokens
-- Live spend for a benchmark run. `agent_run_steps` is written per iteration
-- (the mid-run checkpoint), so a cell that is STILL RUNNING has already
-- accounted for its tokens — while `benchmark_task_runs` only gains the cell
-- after it finalizes. Scoped to the run's own sessions: the harness session
-- (`benchmark:<run>`) and every cell session (`benchmark-task:<run>:…`).
SELECT COALESCE(SUM(s.prompt_tokens), 0),
       COALESCE(SUM(s.completion_tokens), 0),
       COALESCE(SUM(s.total_tokens), 0)
FROM agent_run_steps s
JOIN agent_runs r ON r.run_id = s.run_id
WHERE r.session_id = ?1 OR r.session_id LIKE ?2
-- name: insert_agent_run_step
INSERT INTO agent_run_steps (
    run_id, iteration, llm_content, llm_reasoning, finish_reason, tool_calls_json,
    tool_results_json, started_at, finished_at, prompt_tokens, completion_tokens, total_tokens,
    reasoning_tokens, reasoning_tokens_estimate, usage_source, provider_attempts,
    stream_open_ms, first_token_ms, stream_decode_ms, reasoning_decode_ms, content_decode_ms
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)
-- name: read_agent_run_steps
SELECT iteration, llm_content, llm_reasoning, finish_reason, tool_calls_json,
       tool_results_json, started_at, finished_at, prompt_tokens, completion_tokens, total_tokens,
       reasoning_tokens, reasoning_tokens_estimate, usage_source, provider_attempts,
       stream_open_ms, first_token_ms, stream_decode_ms, reasoning_decode_ms, content_decode_ms
FROM agent_run_steps
WHERE run_id = ?1
ORDER BY iteration
-- name: read_agent_run_events
SELECT event_id, run_id, session_id, name, iteration, message, payload_json, created_at
FROM agent_run_events
WHERE run_id = ?1
ORDER BY created_at
-- name: read_agent_run_events_after
-- The replay window for the SSE surfaces: one session's events past a rowid
-- cursor, in rowid order. Rows insert in emit order (persist precedes the
-- hub publish in push_oxloop_event), so rowid order is stream order and
-- rowid is the per-session monotonic cursor. `LIMIT ?3` bounds the window;
-- callers pass window+1 and treat a full page as "cannot replay, resync".
SELECT rowid, event_id, run_id, session_id, name, iteration, message, payload_json, created_at
FROM agent_run_events
WHERE session_id = ?1 AND rowid > ?2
ORDER BY rowid
LIMIT ?3
-- name: read_latest_session_event_by_name
-- The newest persisted event of one name for one session, excluding one run.
-- Single consumer today: the runner's cross-run prefix check reads the
-- previous run's `oxloop.prefix.start` payload as its comparison point, so a
-- prompt that reshaped or shrank between runs is attributable instead of
-- discovered on the invoice. Created_at sorts correctly as a string only
-- because every writer stores UTC RFC3339; rowid breaks same-instant ties.
SELECT event_id, run_id, session_id, name, iteration, message, payload_json, created_at
FROM agent_run_events
WHERE session_id = ?1 AND name = ?2 AND run_id != ?3
ORDER BY created_at DESC, rowid DESC
LIMIT 1
-- name: read_agent_command_approvals
SELECT id, session_id, run_id, tool_call_id, tool_name, command, reason,
       status, requested_at, resolved_at, resolved_by, arguments_json
FROM agent_command_approvals
WHERE run_id = ?1
ORDER BY requested_at
-- name: read_agent_run_steps_for_runs
SELECT run_id, iteration, llm_content, llm_reasoning, finish_reason, tool_calls_json,
       tool_results_json, started_at, finished_at, prompt_tokens, completion_tokens, total_tokens,
       reasoning_tokens, reasoning_tokens_estimate, usage_source, provider_attempts,
       stream_open_ms, first_token_ms, stream_decode_ms, reasoning_decode_ms, content_decode_ms
FROM agent_run_steps
WHERE run_id IN ({in_clause})
ORDER BY run_id, iteration
-- name: read_agent_run_events_for_runs
SELECT run_id, event_id, session_id, name, iteration, message, payload_json, created_at
FROM agent_run_events
WHERE run_id IN ({in_clause})
ORDER BY run_id, created_at
-- name: read_agent_event_name_counts_for_runs
-- Per-run event-name multiset (run_id, name → count). The analytics
-- aggregate consumes ONLY event names (the retry/recovery tallies and the
-- name histogram), so loading full event rows materialized megabytes of
-- payload/message text the dashboard never reads (F-DP-33).
SELECT run_id, name, COUNT(*) AS event_count
FROM agent_run_events
WHERE run_id IN ({in_clause})
GROUP BY run_id, name
-- name: read_agent_step_stream_timings_for_runs
-- Per-step provider response telemetry for the analytics aggregate: the
-- stream-timing columns plus the decode denominator, and nothing else. The
-- aggregate computes avg/p50/p95/max first-token latency, stream-open
-- latency, and decode throughput from these — loading full step rows would
-- materialize llm_content/tool text the dashboard never reads (F-DP-33).
-- `reasoning_tokens` rides along because a rate's numerator has to hold the
-- tokens of the calls whose windows form its denominator: the reasoning
-- phase's tokens must travel with the reasoning phase's window. `usage_source`
-- rides along for the same reason — a step whose usage was never counted
-- cannot join a rate's numerator, so the reader has to know which steps
-- those were.
SELECT run_id, stream_open_ms, first_token_ms, stream_decode_ms, reasoning_decode_ms, content_decode_ms, completion_tokens, COALESCE(reasoning_tokens, 0) AS reasoning_tokens, usage_source
FROM agent_run_steps
WHERE run_id IN ({in_clause})
ORDER BY run_id, iteration
-- name: read_agent_usage_capture_frames_for_runs
-- The run's per-call provider-usage frames — the very frames the live
-- run-cost line folded while the run streamed, with the stream windows a
-- rate's cohort is measured over.
--
-- The step rows are a different set: a run that failed mid-flight writes
-- few or none, and a reconciliation turn reports usage without writing one.
-- A line reduced from the steps therefore disagrees with the line the
-- operator watched, and the coverage clause it names would change when the
-- run ends. The frames are the per-call ground truth both sides fold, so
-- only the frame's own fields are read here — no content, no tool text.
--
-- `total_tokens_source` rides along for the same reason the step rows carry
-- `usage_source`: a call whose usage was never counted carries zero tokens,
-- so it cannot join a rate's cohort.
--
-- The call's own token figures ride along too: the line's totals are measured
-- over the same calls its count and its rates are, and the run row holds only
-- the last execution of a run that was executed more than once.
--
-- The coverage flags ride along for the same reason: a call that reported a
-- reasoning count, a cache breakdown, or a provider-attempt count is what
-- makes the run row's matching flag true, so the row's totals and the flags
-- that describe them are read from one set of calls.
SELECT run_id,
       COALESCE(json_extract(payload_json, '$.prompt_tokens'), 0) AS prompt_tokens,
       COALESCE(json_extract(payload_json, '$.total_tokens'), 0) AS total_tokens,
       COALESCE(json_extract(payload_json, '$.completion_tokens'), 0) AS completion_tokens,
       COALESCE(json_extract(payload_json, '$.reasoning_tokens'), 0) AS reasoning_tokens,
       COALESCE(json_extract(payload_json, '$.cached_input_tokens'), 0) AS cached_input_tokens,
       COALESCE(json_extract(payload_json, '$.cache_write_tokens'), 0) AS cache_write_tokens,
       COALESCE(json_extract(payload_json, '$.provider_retry_count'), 0) AS provider_retry_count,
       COALESCE(json_extract(payload_json, '$.total_tokens_source'), 'unknown') AS usage_source,
       json_extract(payload_json, '$.stream_open_ms') AS stream_open_ms,
       json_extract(payload_json, '$.first_token_ms') AS first_token_ms,
       json_extract(payload_json, '$.stream_decode_ms') AS stream_decode_ms,
       json_extract(payload_json, '$.reasoning_decode_ms') AS reasoning_decode_ms,
       json_extract(payload_json, '$.content_decode_ms') AS content_decode_ms,
       json_extract(payload_json, '$.provider_attempts') AS provider_attempts,
       COALESCE(json_extract(payload_json, '$.cache_miss_tokens'), 0) AS cache_miss_tokens,
       COALESCE(json_extract(payload_json, '$.visible_reasoning_tokens_estimate'), 0)
         AS visible_reasoning_tokens_estimate,
       CASE WHEN json_extract(payload_json, '$.reasoning_tokens') IS NOT NULL THEN 1 ELSE 0 END
         AS reasoning_reported,
       CASE WHEN json_extract(payload_json, '$.cached_input_tokens') IS NOT NULL
              OR json_extract(payload_json, '$.cache_write_tokens') IS NOT NULL
              OR json_extract(payload_json, '$.cache_miss_tokens') IS NOT NULL
            THEN 1 ELSE 0 END AS cache_breakdown_reported
FROM agent_run_events
WHERE name = 'oxloop.usage.captured' AND run_id IN ({in_clause})
ORDER BY run_id, created_at, event_id
-- name: read_agent_command_approvals_for_runs
SELECT run_id, id, session_id, tool_call_id, tool_name, command, reason,
       status, requested_at, resolved_at, resolved_by, arguments_json
FROM agent_command_approvals
WHERE run_id IN ({in_clause})
ORDER BY run_id, requested_at
-- name: read_agent_command_approval
SELECT id, session_id, run_id, tool_call_id, tool_name, command, reason,
       status, requested_at, resolved_at, resolved_by, arguments_json
FROM agent_command_approvals
WHERE session_id = ?1 AND id = ?2
-- name: list_transient_agent_run_ids
-- The interrupt sweep's event companions: the runs the sweep will finalize,
-- listed first so each can also receive its terminal `oxloop.finished`
-- timeline event after the row update — the row alone reads as finalization,
-- while the event stream would otherwise show a run that started and vanished.
-- `blocked` always qualifies: the broker poll that times an approval out is
-- process-local, so a blocked row cannot outlive the process waiting on it. A
-- `running` row qualifies only when no event is newer than the cutoff — the
-- runner writes one at every iteration boundary, so a fresh trail means a live
-- process is driving it, and the sweep runs in every process that opens this
-- database (a second app instance, a CLI runtime, an isolated dev gateway).
SELECT run_id, session_id
FROM agent_runs
WHERE status = 'blocked'
   OR (status = 'running'
       AND NOT EXISTS (
           SELECT 1 FROM agent_run_events e
           WHERE e.run_id = agent_runs.run_id
             AND e.created_at >= ?1
       ))
-- name: recover_interrupted_agent_runs
-- Finalize the transient rows a sweep can read as orphaned: every `blocked`
-- row, plus `running` rows whose event trail has gone stale (the same liveness
-- test as list_transient_agent_run_ids — a run another process is driving
-- keeps emitting events, and finalizing one would stamp a false terminal event
-- on a live run's timeline). Mark 'interrupted' (distinct from a genuine
-- 'failed' run) with a diagnostic error, so a UI can offer "the run was
-- interrupted — resume?" separately from "the model failed." Mirrors the
-- benchmark-run recovery on startup; a run whose last event is still fresh
-- waits for the periodic zombie reaper, which carries the supervisor's
-- in-process liveness signal.
UPDATE agent_runs
SET status = 'interrupted',
    finished_at = ?1,
    error = 'Run interrupted by shutdown'
WHERE status = 'blocked'
   OR (status = 'running'
       AND NOT EXISTS (
           SELECT 1 FROM agent_run_events e
           WHERE e.run_id = agent_runs.run_id
             AND e.created_at >= ?2
       ))
-- name: list_stale_running_agent_run_ids
-- Zombie candidates: rows still 'running' whose newest persisted event is
-- older than the cutoff (or that never emitted one). The runner emits events
-- at every iteration boundary and on every tool completion, so a live run has
-- fresh events; the caller applies the second signal (the supervisor's live
-- registry, which protects paused runs — their last event can legitimately
-- age past the cutoff while an operator holds them).
SELECT run_id, session_id
FROM agent_runs
WHERE status = 'running'
  AND NOT EXISTS (
      SELECT 1 FROM agent_run_events e
      WHERE e.run_id = agent_runs.run_id
        AND e.created_at >= ?1
  )
-- name: finalize_stale_agent_run
-- Finalize ONE zombie candidate, still only if it is 'running' — a run that
-- finalized between the candidate query and this write is never clobbered.
UPDATE agent_runs
SET status = 'interrupted',
    finished_at = ?2,
    error = ?3
WHERE run_id = ?1 AND status = 'running'

-- name: finalize_orphaned_flight_receipts
-- Heal receipts a dead runner never finalized: a receipt still 'running'
-- whose agent_runs row has reached ANY terminal status copies that row's
-- truth over — status, error, end time. The receipt CHECK deliberately
-- excludes 'interrupted' (see schema.sql), so a zombie-swept run renders
-- 'failed' with the runtime_error outcome: the honest receipt-side reading
-- of "the driving task vanished". Receipts already terminal and receipts of
-- live runs are never touched; idempotent by construction.
UPDATE agent_flight_receipts
SET status = CASE r.status WHEN 'interrupted' THEN 'failed' ELSE r.status END,
    outcome_reason = CASE WHEN r.status = 'interrupted' THEN 'runtime_error'
                          ELSE agent_flight_receipts.outcome_reason END,
    finished_at = COALESCE(agent_flight_receipts.finished_at, r.finished_at, ?1),
    error = COALESCE(r.error, agent_flight_receipts.error),
    updated_at = ?1
FROM agent_runs r
WHERE agent_flight_receipts.run_id = r.run_id
  AND agent_flight_receipts.status = 'running'
  AND r.status <> 'running'

-- name: finalize_agent_run_row
-- Finalize ONE agent run's row to a terminal status. The consult timeout
-- abort drops the Big-Brain child future before the runner's own terminal
-- persist, so the consult's durable row would otherwise stay 'running'
-- forever — the read-projection's stale status is the durable half of F-23.
-- Keyed by session id (the broker's handle on the child session); only
-- touches rows still 'running', so a row the runner already finalized (or
-- a later insert) is never clobbered. Returns the number of rows updated —
-- 0 = already terminal or unknown.
UPDATE agent_runs
SET status = ?2,
    finished_at = ?3,
    error = ?4
WHERE session_id = ?1
  AND status = 'running'

-- name: backfill_agent_run_cache_tokens
-- Repair the durable cache-hit total from the per-call ground truth in the
-- run's `oxloop.usage.captured` payloads — the nested OpenRouter/GLM
-- prompt_tokens_details.cached_tokens or the DeepSeek-native flat
-- prompt_cache_hit_tokens. Consumers (/stats, the desktop usage table, the
-- context donut) read this column, so a wrong number is a wrong bill.
--
-- The repair must sum over the SAME call set the row's other token columns
-- count. A row's `prompt_tokens` is the trajectory's accumulation at persist
-- time, while `agent_run_events` keeps every segment's usage rows; the two
-- diverge when a run is re-issued under one `run_id` (a resume restarts the
-- iteration numbering, so only the last segment persists) or the terminal
-- persist races the run's last call. Summing cached across the whole event
-- history then counts calls the row's prompt tokens never contained — observed
-- as a 4.2M-prompt row carrying 69.8M cached, which the aggregates rendered as
-- a 100% hit rate with MORE cached tokens than the total.
--
-- Two bounds keep the repaired value honest:
--   * SEGMENT — only events at/after the run's LAST `iteration = 0`: a resume
--     restarts iteration numbering, so the last zero opens the segment the
--     persisted row belongs to. A run that never resumed has exactly one zero,
--     so its whole history qualifies and nothing shifts.
--   * PREFIX — within that segment, only the calls whose CUMULATIVE prompt
--     still fits inside the row's `prompt_tokens`: exactly the calls the row
--     counted. Every parser guarantees `cached <= prompt` per call, so a
--     prefix over those calls cannot exceed the row's prompt; `min` is the
--     backstop for a provider that reports a breakdown larger than its own
--     prompt.
-- Direction: a row already inside the bound is never lowered (its events may
-- have been pruned since, so the event truth is a floor, not a measurement);
-- an under-reporting row is raised to the truth and a row violating the subset
-- bound is pulled back inside it. One pass converges and the predicate is then
-- unsatisfiable — the sweep stays idempotent and cheap on databases that never
-- had the gap.
UPDATE agent_runs
SET cached_input_tokens = truth.cached_tokens
FROM (
    SELECT within.run_id AS run_id,
           min(within.cached_tokens, within.prompt_tokens) AS cached_tokens
    FROM (
        SELECT r.run_id AS run_id,
               r.prompt_tokens AS prompt_tokens,
               COALESCE(SUM(calls.cached), 0) AS cached_tokens
        FROM agent_runs AS r
        JOIN (
            SELECT e.run_id AS run_id,
                   COALESCE(
                       json_extract(e.payload_json, '$.raw_usage.prompt_tokens_details.cached_tokens'),
                       json_extract(e.payload_json, '$.raw_usage.prompt_cache_hit_tokens'),
                       0) AS cached,
                   SUM(json_extract(e.payload_json, '$.prompt_tokens')) OVER (
                       PARTITION BY e.run_id ORDER BY e.created_at, e.event_id
                   ) AS prompt_through_call
            FROM agent_run_events AS e
            JOIN (
                SELECT run_id, MAX(created_at) AS segment_start
                FROM agent_run_events
                WHERE name = 'oxloop.usage.captured' AND iteration = 0
                GROUP BY run_id
            ) AS segment
              ON segment.run_id = e.run_id AND e.created_at >= segment.segment_start
            WHERE e.name = 'oxloop.usage.captured'
        ) AS calls
          ON calls.run_id = r.run_id
         AND calls.prompt_through_call <= r.prompt_tokens
        GROUP BY r.run_id
    ) AS within
) AS truth
WHERE agent_runs.run_id = truth.run_id
  AND (agent_runs.cached_input_tokens < truth.cached_tokens
       OR agent_runs.cached_input_tokens > agent_runs.prompt_tokens)

-- name: drop_unattributable_agent_run_cache_tokens
-- The residue of the sweep above: rows whose cached total exceeds their prompt
-- total with NO attributable event truth (their usage events were pruned, or
-- the row counted no prompt tokens at all). Cached is a subset of the prompt,
-- so such a row cannot be read as anything but a contradiction — and capping
-- it at the prompt would claim a 100% hit rate the events never reported.
-- The whole quad is cleared instead: `cache_breakdown_calls = 0` is the
-- coverage gate, so these rows read as "no cache measurement" (n/a) rather
-- than a fabricated 0% or 100%. Satisfiable once, since the clearing removes
-- the condition — idempotent, and a no-op on any database the sweep left sane.
UPDATE agent_runs
SET cached_input_tokens = 0,
    cache_write_tokens = 0,
    cache_miss_tokens = 0,
    cache_breakdown_calls = 0
WHERE cached_input_tokens > prompt_tokens

-- name: read_pending_command_approvals
SELECT id, session_id, run_id, tool_call_id, tool_name, command, reason,
       status, requested_at, resolved_at, resolved_by, arguments_json
FROM agent_command_approvals
WHERE session_id = ?1 AND status = 'pending'
ORDER BY requested_at
LIMIT 20

-- name: list_recently_finished_agent_runs
-- Recently ended runs across every session (the Command Center's "Recently
-- ended" section): terminal rows with a finish stamp inside the caller's
-- cutoff, newest first, no child-table detail. Same 33-column projection as
-- list_agent_runs (agent_run_row_mapper). RFC3339 UTC stamps compare
-- lexicographically, so the `finished_at >= ?1` cutoff is a plain string
-- compare.
SELECT run_id, session_id, channel, user_id, model, status, started_at,
       finished_at, final_response, final_reasoning, error, total_tool_calls,
       prompt_tokens, completion_tokens, total_tokens,
       reported_reasoning_tokens, reasoning_tokens_complete,
       estimated_reasoning_tokens, usage_source, provider_attempts,
       provider_retry_count, provider_attempts_complete,
       thread_id, route_mode,
       requested_agent, selected_agent,
       cached_input_tokens, cache_write_tokens,
       cache_miss_tokens, cache_breakdown_calls,
               reasoning_effort, thinking_style, harness_snapshot_id,
               final_message_id, prompt_section_sizes_json, tool_surface_bytes
       FROM agent_runs
       WHERE finished_at IS NOT NULL
  AND status != 'running'
  AND finished_at >= ?1
ORDER BY finished_at DESC
LIMIT ?2
-- name: agent_run_step_counts_by_session
-- OxLoop iteration count per run for one session (run_id -> steps). The
-- swarm parallelism rollup sums the launch-window runs' counts for the
-- planner-side step figure — same scoping rule as the token rollup, applied
-- by the caller on parsed timestamps.
SELECT r.run_id AS run_id, COUNT(*) AS steps
FROM agent_run_steps s
JOIN agent_runs r ON r.run_id = s.run_id
WHERE r.session_id = :session_id
GROUP BY r.run_id

-- name: list_running_runs_with_finished_event
-- Lost-finalization candidates: rows still 'running' whose event stream
-- carries an oxloop.finished event (the runner persists events incrementally
-- and best-effort, so the terminal event can outlive a failed terminal row
-- write — the 2026-09-20 incident where the audit transaction died and the
-- row stayed 'running' until the reaper mislabeled it 'interrupted').
-- Newest finished event per run; the caller parses the status from the
-- payload (or the message, for events recorded before the payload carried
-- it) and finalizes the row with it.
SELECT r.run_id, r.session_id, e.payload_json, e.message, e.created_at
FROM agent_runs r
JOIN agent_run_events e ON e.run_id = r.run_id AND e.name = 'oxloop.finished'
WHERE r.status = 'running'
ORDER BY r.run_id, e.created_at

-- name: finalize_agent_run_from_event
-- Finalize ONE lost-finalization row with the status its own finished event
-- recorded. Same never-clobber guard as finalize_stale_agent_run: only a
-- row still 'running' is touched. finished_at comes from the event (the
-- wall-clock moment the loop actually finished), error NULL — this run did
-- NOT fail; only its row write did.
UPDATE agent_runs
SET status = ?2,
    finished_at = ?3,
    error = NULL
WHERE run_id = ?1 AND status = 'running'

-- name: get_run_cache_quad_by_session
-- The cache quad of the newest run in a session — the base-sample usage the
-- benchmark cell's efficiency stamp copies at cell finalize. Newest-first so
-- a session with more than one run resolves to the one that produced the
-- receipt (sample sessions are fresh per sample, so that is the only run in
-- the normal case).
SELECT cached_input_tokens, cache_write_tokens, cache_miss_tokens, cache_breakdown_calls
FROM agent_runs
WHERE session_id = ?1
ORDER BY started_at DESC, run_id DESC
LIMIT 1

-- name: upsert_harness_snapshot
-- Content-addressed: identical effective configs share one row, so a day of
-- runs under the same levers costs one insert. DO NOTHING on conflict — the
-- winner's config_json is the same bytes (the hash covers them).
INSERT INTO harness_snapshots (config_hash, config_json, oxagent_version, code_revision, created_at)
VALUES (?1, ?2, ?3, ?4, ?5)
ON CONFLICT(config_hash) DO NOTHING

-- name: get_harness_snapshot_id
SELECT snapshot_id FROM harness_snapshots WHERE config_hash = ?1

-- name: read_agent_run_events_by_name
-- Every persisted event of one name, newest first, across sessions — the
-- `decisions audit` shadow read (bounded by the caller's limit).
SELECT event_id, run_id, session_id, name, iteration, message, payload_json, created_at
FROM agent_run_events
WHERE name = ?1
ORDER BY created_at DESC
LIMIT ?2

-- name: upsert_agent_run_step
-- Mid-run audit checkpoint (F-DP-18): same row shape as insert_agent_run_step,
-- but re-persisting an iteration UPDATES it instead of requiring the terminal
-- path's delete-all-then-reinsert sweep.
INSERT INTO agent_run_steps (
    run_id, iteration, llm_content, llm_reasoning, finish_reason, tool_calls_json,
    tool_results_json, started_at, finished_at, prompt_tokens, completion_tokens, total_tokens,
    reasoning_tokens, reasoning_tokens_estimate, usage_source, provider_attempts,
    stream_open_ms, first_token_ms, stream_decode_ms, reasoning_decode_ms, content_decode_ms
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)
ON CONFLICT(run_id, iteration) DO UPDATE SET
    llm_content = excluded.llm_content,
    llm_reasoning = excluded.llm_reasoning,
    finish_reason = excluded.finish_reason,
    tool_calls_json = excluded.tool_calls_json,
    tool_results_json = excluded.tool_results_json,
    started_at = excluded.started_at,
    finished_at = excluded.finished_at,
    prompt_tokens = excluded.prompt_tokens,
    completion_tokens = excluded.completion_tokens,
    total_tokens = excluded.total_tokens,
    reasoning_tokens = excluded.reasoning_tokens,
    reasoning_tokens_estimate = excluded.reasoning_tokens_estimate,
    usage_source = excluded.usage_source,
    provider_attempts = excluded.provider_attempts,
    stream_open_ms = excluded.stream_open_ms,
    first_token_ms = excluded.first_token_ms,
    stream_decode_ms = excluded.stream_decode_ms,
    reasoning_decode_ms = excluded.reasoning_decode_ms,
    content_decode_ms = excluded.content_decode_ms

-- name: max_agent_run_step_iteration
-- Checkpoint cursor: the highest iteration already persisted for a run, -1
-- when none are. Checkpoints write only iterations above it.
SELECT COALESCE(MAX(iteration), -1) FROM agent_run_steps WHERE run_id = ?1

-- name: list_agent_runs_disagreeing_with_usage_frames
-- The run rows whose usage columns disagree with the sum of the run's own
-- usage frames — the historical rows the write path's change did not
-- rewrite. A run row is written per execution, so a run executed more than
-- once (a re-issued send) kept only its last execution's slice, and every
-- surface reading the durable bill (the analytics totals, the usage panel,
-- the session list's spend) read light against the store's own per-call
-- record.
--
-- The candidate set is every row the repair would change: a token total
-- the frames' sum exceeds (the repair never lowers one), a coverage flag
-- that disagrees with the frames' derivation (the flags were computed over
-- one execution, so a row can straddle two sets even when its totals
-- happen to coincide), a provenance that disagrees, and an attempt count
-- the frames do not confirm. The frames must DOMINATE the row: a row whose
-- totals already meet or exceed the frames' sum is left alone (the frames
-- are then a partial record of the run), so it is not a candidate. The
-- filter is a superset — the repair itself is decided from the frames in
-- Rust, by the same derivation the write path uses.
--
-- A run the store holds no frames for is not a candidate: there is no
-- per-call record to re-derive it from, and the write path's fallback
-- keeps the row's own totals.
SELECT r.run_id AS run_id,
       r.prompt_tokens AS prompt_tokens,
       r.completion_tokens AS completion_tokens,
       r.total_tokens AS total_tokens,
       r.reported_reasoning_tokens AS reported_reasoning_tokens,
       r.reasoning_tokens_complete AS reasoning_tokens_complete,
       r.estimated_reasoning_tokens AS estimated_reasoning_tokens,
       r.usage_source AS usage_source,
       r.provider_attempts AS provider_attempts,
       r.provider_retry_count AS provider_retry_count,
       r.provider_attempts_complete AS provider_attempts_complete,
       r.cached_input_tokens AS cached_input_tokens,
       r.cache_write_tokens AS cache_write_tokens,
       r.cache_miss_tokens AS cache_miss_tokens,
       r.cache_breakdown_calls AS cache_breakdown_calls
FROM agent_runs AS r
JOIN (
    SELECT run_id,
           COUNT(*) AS calls,
           SUM(COALESCE(json_extract(payload_json, '$.prompt_tokens'), 0)) AS prompt_tokens,
           SUM(COALESCE(json_extract(payload_json, '$.completion_tokens'), 0)) AS completion_tokens,
           SUM(COALESCE(json_extract(payload_json, '$.total_tokens'), 0)) AS total_tokens,
           SUM(COALESCE(json_extract(payload_json, '$.reasoning_tokens'), 0)) AS reasoning_tokens,
           SUM(COALESCE(json_extract(payload_json, '$.visible_reasoning_tokens_estimate'), 0))
               AS estimated_reasoning_tokens,
           SUM(COALESCE(json_extract(payload_json, '$.cached_input_tokens'), 0)) AS cached_input_tokens,
           SUM(COALESCE(json_extract(payload_json, '$.cache_write_tokens'), 0)) AS cache_write_tokens,
           SUM(CASE WHEN json_extract(payload_json, '$.cached_input_tokens') IS NOT NULL
                      OR json_extract(payload_json, '$.cache_write_tokens') IS NOT NULL
                      OR json_extract(payload_json, '$.cache_miss_tokens') IS NOT NULL
                    THEN COALESCE(json_extract(payload_json, '$.cache_miss_tokens'), 0)
                    ELSE 0 END) AS cache_miss_tokens,
           SUM(CASE WHEN json_extract(payload_json, '$.reasoning_tokens') IS NOT NULL
                    THEN 1 ELSE 0 END) AS reasoning_reported,
           SUM(CASE WHEN json_extract(payload_json, '$.provider_attempts') IS NOT NULL
                    THEN 1 ELSE 0 END) AS attempts_reported,
           SUM(COALESCE(json_extract(payload_json, '$.provider_attempts'), 0)) AS attempt_sum,
           SUM(COALESCE(json_extract(payload_json, '$.provider_retry_count'), 0)) AS retry_sum,
           COUNT(DISTINCT COALESCE(json_extract(payload_json, '$.total_tokens_source'), 'unknown'))
               AS sources,
           MIN(COALESCE(json_extract(payload_json, '$.total_tokens_source'), 'unknown'))
               AS one_source,
           SUM(CASE WHEN json_extract(payload_json, '$.cached_input_tokens') IS NOT NULL
                      OR json_extract(payload_json, '$.cache_write_tokens') IS NOT NULL
                      OR json_extract(payload_json, '$.cache_miss_tokens') IS NOT NULL
                    THEN 1 ELSE 0 END) AS breakdown_calls
    FROM agent_run_events
    WHERE name = 'oxloop.usage.captured'
    GROUP BY run_id
) AS frames ON frames.run_id = r.run_id
WHERE frames.prompt_tokens >= r.prompt_tokens
  AND frames.completion_tokens >= r.completion_tokens
  AND frames.total_tokens >= r.total_tokens
  AND (r.prompt_tokens < frames.prompt_tokens
   OR r.completion_tokens < frames.completion_tokens
   OR r.total_tokens < frames.total_tokens
   OR r.reported_reasoning_tokens < frames.reasoning_tokens
   OR r.estimated_reasoning_tokens < frames.estimated_reasoning_tokens
   OR r.cached_input_tokens < frames.cached_input_tokens
   OR r.cache_write_tokens < frames.cache_write_tokens
   OR r.cache_miss_tokens < frames.cache_miss_tokens
   OR r.reasoning_tokens_complete <> (CASE WHEN frames.reasoning_reported = frames.calls
                                           THEN 1 ELSE 0 END)
   OR r.provider_attempts_complete <> (CASE WHEN frames.attempts_reported = frames.calls
                                            THEN 1 ELSE 0 END)
   OR r.cache_breakdown_calls <> frames.breakdown_calls
   OR r.usage_source <> (CASE WHEN frames.sources = 1 THEN frames.one_source ELSE 'mixed' END)
   OR r.provider_attempts IS NOT (CASE WHEN frames.attempts_reported = frames.calls
                                       THEN frames.attempt_sum ELSE NULL END)
   OR r.provider_retry_count IS NOT (CASE WHEN frames.attempts_reported = frames.calls
                                          THEN frames.retry_sum ELSE NULL END))

-- name: update_agent_run_usage_totals
-- The run row's usage columns, re-derived from the run's own usage frames.
-- Only the durable bill's columns: the row's status, response and tool
-- count belong to the runner, not to the sweep.
UPDATE agent_runs SET
    prompt_tokens = ?2,
    completion_tokens = ?3,
    total_tokens = ?4,
    reported_reasoning_tokens = ?5,
    reasoning_tokens_complete = ?6,
    estimated_reasoning_tokens = ?7,
    usage_source = ?8,
    provider_attempts = ?9,
    provider_retry_count = ?10,
    provider_attempts_complete = ?11,
    cached_input_tokens = ?12,
    cache_write_tokens = ?13,
    cache_miss_tokens = ?14,
    cache_breakdown_calls = ?15
WHERE run_id = ?1

-- name: read_loop_hygiene_baselines
-- DECK-21: per completed run — the persisted iteration spread (distinct
-- non-null iterations, highest iteration) plus the session id the
-- transcript-side repeat-chain read walks.
SELECT r.run_id,
       r.session_id,
       r.status,
       (SELECT COUNT(DISTINCT e.iteration)
          FROM agent_run_events e
         WHERE e.run_id = r.run_id AND e.iteration IS NOT NULL),
       (SELECT MAX(e.iteration) FROM agent_run_events e WHERE e.run_id = r.run_id),
       r.total_tool_calls
FROM agent_runs r
WHERE r.status IN ('completed', 'succeeded')
ORDER BY r.started_at DESC
LIMIT ?1

-- name: read_session_tool_call_sequence
-- DECK-21: one session's assistant tool-call rows in transcript order —
-- the identical-repeat chain computation walks these by row id.
SELECT m.id, m.tool_calls_json
FROM messages m
WHERE m.session_id = ?1 AND m.role = 'assistant' AND m.tool_calls_json != '[]'
ORDER BY m.id
