-- v68: sweep-predicate indexes. The age-based retention sweeps and the run
-- reapers predicate on columns no existing index leads with, so each pass
-- full-scanned its table while holding a pool connection:
--
--   * `agent_run_events.created_at` / `agent_run_steps.started_at` — the two
--     highest-volume audit tables, swept at gateway startup and on every
--     sweep interval.
--   * `agent_runs.status` — the startup re-queue sweep (`status IN
--     ('running','blocked')`) and the zombie reaper's `status = 'running'`
--     candidate list. Plain rather than partial: SQLite only applies a
--     partial index when the query predicate implies the index predicate, and
--     the `IN`-list form does not imply a `= 'running'` partial index.
--
-- Index-only and non-destructive: no column or row changes. `IF NOT EXISTS`
-- keeps the merge replayable on a database that already carries them.
CREATE INDEX IF NOT EXISTS idx_agent_run_events_created
    ON agent_run_events(created_at);

CREATE INDEX IF NOT EXISTS idx_agent_run_steps_started
    ON agent_run_steps(started_at);

CREATE INDEX IF NOT EXISTS idx_agent_runs_status
    ON agent_runs(status);
