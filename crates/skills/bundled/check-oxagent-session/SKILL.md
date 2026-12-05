---
name: check-oxagent-session
description: Assess the status, performance, failures, and tool friction of an OxAgent session or run using read-only telemetry.
---

# Check an OxAgent session

Use `memory_query` for session diagnostics. Do not search operator state for
logs, run SQLite against a database file, or load raw transcripts by default.
This tool reports persisted telemetry, not raw gateway logs. If it is not on
the tool surface, report that limitation instead of retrying through the shell.

1. If the operator did not name a session, call
   `memory_query` with `{"rollup":"session_overview"}`. If they did, query the
   requested ID directly (use the ID as stored; check both forms when a pasted
   `session-<uuid>` may be a display label):

   ```sql
   SELECT run_id, status, model, started_at, finished_at, total_tool_calls,
          provider_attempts, prompt_tokens, completion_tokens
   FROM agent_runs WHERE session_id = '<session ID>'
   ORDER BY started_at DESC LIMIT 10
   ```

2. Use `{"rollup":"diagnostics_schema","limit":200}` to find actual table and column names
   before writing follow-up SQL. Inspect `agent_run_events` for run-level
   issues. New tool completion events expose `outcome` and `reason_code` in
   `payload_json`. For older runs, a completion event by itself does not say
   whether a call succeeded; inspect persisted step results instead:

   ```sql
   SELECT s.iteration, json_extract(t.value, '$.tool_name') AS tool, count(*) AS failures
   FROM agent_run_steps s CROSS JOIN json_each(s.tool_results_json) t
   WHERE s.run_id = '<run ID>' AND json_extract(t.value, '$.error') IS NOT NULL
   GROUP BY s.iteration, tool ORDER BY s.iteration LIMIT 50
   ```

3. Keep queries bounded and project only the metadata needed. Do not print raw
   arguments, results, transcript text, or credentials in bulk. Report the run
   status, observed impact and recovery, and distinguish contract bugs from
   expected policy denials. For cross-session recurrence, summarize counts
   across a stated time window and distinguish calls from distinct sessions.
