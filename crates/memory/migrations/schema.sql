-- OxAgent SQLite Schema — Single authoritative definition
-- Version: 107 (keep in sync with SQLITE_SCHEMA_VERSION and the final
-- schema_migrations stamp below)
-- Keep this as the authoritative fresh schema. When a schema change lands that
-- an existing database can survive (non-destructive: add/rename column, rewrite
-- a value), register a one-step forward migration in SCHEMA_MERGES instead of
-- rebuilding the database.

PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

------------------------------------------------------------------------------
-- Schema tracking
------------------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY,
    applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

------------------------------------------------------------------------------
-- Core: sessions + messages
------------------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    title TEXT,
    channel TEXT,
    metadata_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(metadata_json)),
    -- Swarm hierarchy link (Part 2 of the Grug Swarm track). A small-Brain
    -- session spawned by a Big Brain's delegate/swarm_investigate tool stores
    -- its parent here; `wave_index` records which wave of the run spawned it.
    -- Both nullable so every non-swarm session is unaffected. See the flat-
    -- persistence decision in docs/grug-swarm.md §2.6.
    parent_session_id TEXT,
    wave_index INTEGER,
    -- Operator visibility (v48). Virtual generated column over the
    -- `oxagent.hidden` metadata key (JSON true or 1 — the same truthiness
    -- `json_bool` accepts), set by the benchmark runner on its bookkeeping
    -- sessions. Virtual: no storage, computed per read, recomputed
    -- automatically whenever metadata_json changes. Read-side queries filter
    -- `hidden = 0` so list views never deserialize metadata for sessions they
    -- would discard in Rust.
    hidden INTEGER GENERATED ALWAYS AS (
        COALESCE(json_extract(metadata_json, '$."oxagent.hidden"') = 1, 0)
    ) VIRTUAL,
    -- Archived state (v66). Same pattern as `hidden`, over the
    -- `oxagent.archived` metadata key (JSON true or 1 — the same truthiness
    -- `json_bool` accepts). Virtual: no storage, computed per read,
    -- recomputed automatically whenever metadata_json changes. List views
    -- filter `archived` in SQL (the `?archived=` query selects the slice)
    -- instead of building rows and dropping them in Rust.
    archived INTEGER GENERATED ALWAYS AS (
        COALESCE(json_extract(metadata_json, '$."oxagent.archived"') = 1, 0)
    ) VIRTUAL,
    -- Messages in this session (v67). Denormalized so list views count
    -- without a per-session `COUNT(*)` over `messages` — that scan is
    -- O(rows in session) per session per refresh, a column read is O(1).
    -- Maintained by `insert_message` (increment) and truncation (decrement);
    -- backfilled by the v66→v67 merge for rows that predate the column.
    message_count INTEGER NOT NULL DEFAULT 0
);

-- Sessions are listed most-recent-on-top (ORDER BY updated_at DESC). The
-- trailing `id` serves that sort's tiebreaker in-index (no TEMP B-TREE per
-- list read); it replaced the plain updated_at index in v48.
CREATE INDEX IF NOT EXISTS idx_sessions_updated_id
    ON sessions(updated_at DESC, id);

-- Consult/swarm hierarchy lookups (`list_consult_runs` joins on
-- sessions.parent_session_id; `list_child_sessions` walks a parent's
-- children). v90's wider (parent_session_id, created_at, id) index below
-- serves every parent_session_id lookup — seek, ordered, covering — so the
-- older single-column prefix (v48) is gone: never chosen by the planner,
-- pure duplicate bytes per row (v98).

-- The archive-slice list reads (`hidden = 0 AND archived = ?1` ordered by
-- updated_at DESC, id — both `*_archive_view` queries) seek this index
-- instead of scanning the recency index and filtering every row: the two
-- virtual generated columns lead, so one slice is contiguous, and the
-- trailing updated_at DESC, id serves the sort in-index.
CREATE INDEX IF NOT EXISTS idx_sessions_slice_updated_id
    ON sessions(hidden, archived, updated_at DESC, id);

-- Child walks (`list_child_sessions`) seek the parent's children in spawn
-- order in-index; the parent-only index served the filter but left the
-- created_at, id sort to a TEMP B-TREE per read.
CREATE INDEX IF NOT EXISTS idx_sessions_parent_created_id
    ON sessions(parent_session_id, created_at, id);

-- Message order within a session is the AUTOINCREMENT `id` (globally
-- monotonic, unique per session). The previous `ordinal` column + its
-- append/prepend helpers were removed in v15: ordering by `id` gives the
-- same result without a redundant column or the negative-ordinal prepend
-- path.
CREATE TABLE IF NOT EXISTS messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    role TEXT NOT NULL CHECK (role IN ('user', 'assistant', 'tool', 'system')),
    content TEXT NOT NULL,
    timestamp TEXT NOT NULL,
    tool_calls_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(tool_calls_json)),
    tool_results_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(tool_results_json)),
    attachments_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(attachments_json)),
    tool_call_id TEXT,
    model TEXT,
    -- v26: reasoning/chain-of-thought text captured from the assistant's turn.
    -- Nullable — non-assistant rows and pre-v26 rows have no value. Re-sent to
    -- the provider on subsequent turns (gated by `[agent] send_reasoning_in_history`)
    -- so reasoning rides into the next call and shows up as its own context slice.
    reasoning_content TEXT,
    reasoning_ms INTEGER,
    -- v75: the loop held this turn (an explicit gate asked the model to
    -- finish); the transcript renders a muted held note instead of letting
    -- the turn read as an ordinary answer. 0 on every pre-v75 row.
    held INTEGER NOT NULL DEFAULT 0,
    -- v85: send provenance for user rows. `continue` marks a client-initiated
    -- continuation nudge (a Continue button / retry fallback), so a transcript
    -- can render it as a nudge chip instead of a bubble wearing the
    -- operator's words. NULL on the operator's own sends, non-user rows, and
    -- every pre-v85 row.
    origin TEXT
);

-- Composite index for role-filtered message lookups (summary queries that seek
-- the first user message or last non-tool/system message of a session).
CREATE INDEX IF NOT EXISTS idx_messages_session_role_id
    ON messages(session_id, role, id);

-- Hot-path ordering index for full-window reads. The agent assembles context
-- every turn via `ORDER BY id` (and `ORDER BY id DESC LIMIT n`) on the
-- messages of one session. The role-leading index above cannot satisfy that
-- ordering — its within-session order is by `role` then `id` — so every read
-- historically fell back to a TEMP B-TREE sort of the whole session. This
-- (session_id, id) index makes those reads an already-ordered index range
-- scan (forward for full history, backward for the recent-tail window and for
-- the context-checkpoint delta). It is not a prefix of idx_messages_session_role_id.
CREATE INDEX IF NOT EXISTS idx_messages_session_id
    ON messages(session_id, id);

-- v43: FTS5 literal search index over message content.
-- External-content table over `messages` — the index never
-- duplicates storage — with triggers keeping it in sync on append, content
-- update, and delete (`/clear`). The **trigram** tokenizer keeps the
-- substring-match semantics of the LIKE search it replaces (code-heavy
-- content has no token boundaries) with case-insensitive matching; queries
-- shorter than three characters return nothing (trigram's lower bound). The
-- migration path populates the index via the `rebuild` command; fresh
-- databases are filled by the insert trigger.
--
-- Coverage (v77): only user/assistant rows are indexed. Both search
-- consumers (`search_messages`, `search_messages_ranked`) filter
-- `role IN ('user', 'assistant')` after the match, so tool/system rows —
-- the highest-volume class in agent sessions — were pure index cost
-- (~2.4× content size, ~5× tool-append latency). The role guards keep the
-- index exactly equal to the match set the queries can return; the v76 →
-- v77 merge evicts the already-indexed non-chat rows.
CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
    content,
    content = 'messages',
    content_rowid = 'id',
    tokenize = 'trigram'
);

CREATE TRIGGER IF NOT EXISTS messages_fts_insert
AFTER INSERT ON messages
WHEN new.role IN ('user', 'assistant')
BEGIN
    INSERT INTO messages_fts(rowid, content) VALUES (new.id, new.content);
END;

CREATE TRIGGER IF NOT EXISTS messages_fts_update
AFTER UPDATE OF content ON messages
WHEN old.role IN ('user', 'assistant')
BEGIN
    INSERT INTO messages_fts(messages_fts, rowid, content)
        VALUES ('delete', old.id, old.content);
    INSERT INTO messages_fts(rowid, content) VALUES (new.id, new.content);
END;

CREATE TRIGGER IF NOT EXISTS messages_fts_delete
AFTER DELETE ON messages
WHEN old.role IN ('user', 'assistant')
BEGIN
    INSERT INTO messages_fts(messages_fts, rowid, content)
        VALUES ('delete', old.id, old.content);
END;

------------------------------------------------------------------------------
-- Core: session lifecycle
------------------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS session_worker_state (
    session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
    goal TEXT,
    status TEXT NOT NULL CHECK (status IN ('idle', 'planning', 'running', 'blocked')),
    auto_run INTEGER NOT NULL DEFAULT 0 CHECK (auto_run IN (0, 1)),
    run_requested INTEGER NOT NULL DEFAULT 0 CHECK (run_requested IN (0, 1)),
    current_item_id TEXT,
    last_started_at TEXT,
    last_finished_at TEXT,
    last_error TEXT,
    paused INTEGER NOT NULL DEFAULT 0 CHECK (paused IN (0, 1))
);

CREATE TABLE IF NOT EXISTS checklist_items (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    details TEXT,
    guidance_ids_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(guidance_ids_json)),
    status TEXT NOT NULL CHECK (status IN ('pending', 'in_progress', 'done', 'blocked')),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    outcome TEXT
);

CREATE INDEX IF NOT EXISTS idx_checklist_items_session_created_at
    ON checklist_items(session_id, created_at, id);

CREATE TABLE IF NOT EXISTS inbox_items (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    message TEXT NOT NULL,
    source TEXT,
    channel TEXT,
    status TEXT NOT NULL CHECK (status IN ('pending', 'processed', 'failed')),
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    last_attempt_at TEXT,
    created_at TEXT NOT NULL,
    processed_at TEXT
);

CREATE INDEX IF NOT EXISTS idx_inbox_items_session_created_at
    ON inbox_items(session_id, created_at, id);

CREATE TABLE IF NOT EXISTS session_guidance (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    guidance TEXT NOT NULL,
    tags_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(tags_json)),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_session_guidance_session_created_at
    ON session_guidance(session_id, created_at, id);

CREATE TABLE IF NOT EXISTS scheduled_tasks (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    prompt TEXT NOT NULL,
    schedule TEXT NOT NULL,
    delivery TEXT NOT NULL CHECK (delivery IN ('task', 'inbox')),
    guidance_ids_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(guidance_ids_json)),
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    last_run_at TEXT,
    next_run_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

-- Session-scoped reads (`read_scheduled_tasks`: WHERE session_id ORDER BY
-- created_at, id) follow the checklist/inbox family pattern so the per-session
-- listing is an ordered index scan — no TEMP B-TREE sort. The scheduler's
-- due-task scan (`enabled = 1 AND next_run_at > now`, no session filter) is
-- served separately by idx_scheduled_tasks_enabled_next_run below; no query
-- ever pairs session_id with next_run_at (v51 dropped that earlier shape).
CREATE INDEX IF NOT EXISTS idx_scheduled_tasks_session_created_at
    ON scheduled_tasks(session_id, created_at, id);
CREATE INDEX IF NOT EXISTS idx_scheduled_tasks_enabled_next_run
    ON scheduled_tasks(enabled, next_run_at);

------------------------------------------------------------------------------
-- Agent audit
------------------------------------------------------------------------------

-- One row per distinct effective harness configuration (the loop-shaping
-- config each run executed under: posture, gate pins, router engine, …).
-- Runs reference the row their config hash resolved to, so an ablation can
-- prove which lever differed between two arms instead of trusting a label.
CREATE TABLE IF NOT EXISTS harness_snapshots (
    snapshot_id INTEGER PRIMARY KEY,
    config_hash TEXT NOT NULL UNIQUE,
    config_json TEXT NOT NULL,
    oxagent_version TEXT NOT NULL,
    code_revision TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS agent_runs (
    run_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    channel TEXT NOT NULL,
    user_id TEXT,
    model TEXT NOT NULL,
    status TEXT NOT NULL CHECK (
        status IN ('running', 'completed', 'failed', 'blocked',
                   'max_iterations', 'llm_error', 'tool_error',
                   'canceled', 'cancelled', 'succeeded',
                   'interrupted')
    ),
    started_at TEXT NOT NULL,
    finished_at TEXT,
    final_response TEXT,
    final_reasoning TEXT,
    error TEXT,
    total_tool_calls INTEGER NOT NULL DEFAULT 0 CHECK (total_tool_calls >= 0),
    prompt_tokens INTEGER NOT NULL DEFAULT 0 CHECK (prompt_tokens >= 0),
    completion_tokens INTEGER NOT NULL DEFAULT 0 CHECK (completion_tokens >= 0),
    total_tokens INTEGER NOT NULL DEFAULT 0 CHECK (total_tokens >= 0),
    reported_reasoning_tokens INTEGER NOT NULL DEFAULT 0 CHECK (reported_reasoning_tokens >= 0),
    reasoning_tokens_complete INTEGER NOT NULL DEFAULT 0 CHECK (reasoning_tokens_complete IN (0, 1)),
    estimated_reasoning_tokens INTEGER NOT NULL DEFAULT 0 CHECK (estimated_reasoning_tokens >= 0),
    usage_source TEXT NOT NULL DEFAULT 'unknown' CHECK (usage_source IN ('provider_reported', 'provider_components', 'mixed', 'unknown')),
    provider_attempts INTEGER CHECK (provider_attempts IS NULL OR provider_attempts >= 0),
    provider_retry_count INTEGER CHECK (provider_retry_count IS NULL OR provider_retry_count >= 0),
    provider_attempts_complete INTEGER NOT NULL DEFAULT 0 CHECK (provider_attempts_complete IN (0, 1)),
    cached_input_tokens INTEGER NOT NULL DEFAULT 0 CHECK (cached_input_tokens >= 0),
    cache_write_tokens INTEGER NOT NULL DEFAULT 0 CHECK (cache_write_tokens >= 0),
    cache_miss_tokens INTEGER NOT NULL DEFAULT 0 CHECK (cache_miss_tokens >= 0),
    cache_breakdown_calls INTEGER NOT NULL DEFAULT 0 CHECK (cache_breakdown_calls >= 0),
    -- v100 (DECK-22): the run's first prompt build, per injected section —
    -- the durable line items behind "which section is large" — and the
    -- serialized byte size of the run's start-of-run tool surface. '[]' /
    -- NULL on every row written before v100 and runs with no accounting.
    prompt_section_sizes_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(prompt_section_sizes_json)),
    tool_surface_bytes INTEGER CHECK (tool_surface_bytes IS NULL OR tool_surface_bytes >= 0),
    thread_id TEXT NOT NULL,
    route_mode TEXT,
    requested_agent TEXT,
    selected_agent TEXT,
    reasoning_effort TEXT,
    thinking_style TEXT,
    -- v87 → v88: the assistant message row holding this run's answer (NULL
    -- for a run that produced no answer text — cancelled, errored, or
    -- tool-only — and for every row written before the column existed). The
    -- durable anchor a transcript uses to hang the run's own cost line under
    -- the turn it belongs to; matching on content or ordering instead
    -- misattributes every later turn once one run ends without an answer.
    -- Declared before `harness_snapshot_id` rather than last on purpose: the
    -- v90 → v91 migration drops this column back off, and SQLite's DROP COLUMN
    -- rewrites the stored CREATE TABLE text by span, so a comment block above
    -- the LAST column survives the removal as a dangling comment and the
    -- rewrite fails as "incomplete input".
    final_message_id INTEGER,
    harness_snapshot_id INTEGER REFERENCES harness_snapshots(snapshot_id)
);

CREATE INDEX IF NOT EXISTS idx_agent_runs_session_started
    ON agent_runs(session_id, started_at DESC);

-- Global recency ordering for the all-runs list (`list_all_agent_runs`), the
-- flight recorder, and analytics that browse runs across every session. The
-- session-leading index above cannot serve a session-less `ORDER BY started_at`.
CREATE INDEX IF NOT EXISTS idx_agent_runs_started
    ON agent_runs(started_at DESC, run_id);

-- The reaper predicates (`startup recovery`'s `status IN ('running','blocked')`
-- sweep and the zombie reaper's `status = 'running'` candidate list, v68) run
-- against a table that grows one row per run forever, and neither
-- `started_at`-leading index can serve a status predicate. Plain, not partial:
-- SQLite only uses a partial index when the query's predicate implies the
-- index's, which the `IN`-list sweep does not — and at one entry per run row
-- the index is cheap next to the events/steps tables it protects.
CREATE INDEX IF NOT EXISTS idx_agent_runs_status
    ON agent_runs(status);

-- Per-iteration run telemetry. The heavy payload columns are storage-
-- compacted at write time (bounded content/reasoning heads, oversized tool
-- arguments and result data replaced with `{storage_elided: <size>}` markers,
-- result outputs keeping a receipt-fidelity head): the messages table is the
-- authoritative transcript, so this table mirrors no payload bytes. The v56
-- migration rewrote existing rows to the same shape.
CREATE TABLE IF NOT EXISTS agent_run_steps (
    run_id TEXT NOT NULL,
    iteration INTEGER NOT NULL,
    llm_content TEXT NOT NULL,
    llm_reasoning TEXT,
    finish_reason TEXT,
    tool_calls_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(tool_calls_json)),
    tool_results_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(tool_results_json)),
    started_at TEXT NOT NULL,
    finished_at TEXT,
    prompt_tokens INTEGER NOT NULL DEFAULT 0 CHECK (prompt_tokens >= 0),
    completion_tokens INTEGER NOT NULL DEFAULT 0 CHECK (completion_tokens >= 0),
    total_tokens INTEGER NOT NULL DEFAULT 0 CHECK (total_tokens >= 0),
    reasoning_tokens INTEGER CHECK (reasoning_tokens IS NULL OR reasoning_tokens >= 0),
    reasoning_tokens_estimate INTEGER CHECK (reasoning_tokens_estimate IS NULL OR reasoning_tokens_estimate >= 0),
    usage_source TEXT NOT NULL DEFAULT 'unknown' CHECK (usage_source IN ('provider_reported', 'provider_components', 'unknown')),
    provider_attempts INTEGER CHECK (provider_attempts IS NULL OR provider_attempts >= 0),
    -- Stream phase windows (ms) for the model turn behind this step, from the
    -- loop's streaming path. All NULL on whole-turn responses (no observable
    -- chunk boundaries) and on rows written before v83. Durations, not rates:
    -- readers derive tok/s as completion_tokens / (stream_decode_ms / 1000).
    stream_open_ms INTEGER CHECK (stream_open_ms IS NULL OR stream_open_ms >= 0),
    first_token_ms INTEGER CHECK (first_token_ms IS NULL OR first_token_ms >= 0),
    stream_decode_ms INTEGER CHECK (stream_decode_ms IS NULL OR stream_decode_ms >= 0),
    reasoning_decode_ms INTEGER CHECK (reasoning_decode_ms IS NULL OR reasoning_decode_ms >= 0),
    content_decode_ms INTEGER CHECK (content_decode_ms IS NULL OR content_decode_ms >= 0),
    PRIMARY KEY (run_id, iteration),
    FOREIGN KEY (run_id) REFERENCES agent_runs(run_id) ON DELETE CASCADE
);

-- Retention deletes steps with `WHERE started_at < ?` (v68) — the same sweep
-- as the events index above, on the second-highest-volume audit table. The
-- primary key is (run_id, iteration), so nothing serves the predicate today.
CREATE INDEX IF NOT EXISTS idx_agent_run_steps_started
    ON agent_run_steps(started_at);

CREATE TABLE IF NOT EXISTS agent_compressed_summaries (
    summary_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    original_message_count INTEGER NOT NULL CHECK (original_message_count >= 0),
    protected_message_count INTEGER NOT NULL CHECK (protected_message_count >= 0),
    summary TEXT NOT NULL,
    created_at TEXT NOT NULL,
    reason TEXT NOT NULL DEFAULT 'unknown'
);

CREATE INDEX IF NOT EXISTS idx_agent_summaries_session_created
    ON agent_compressed_summaries(session_id, created_at DESC);

-- Durable context projections. The message log remains authoritative; each
-- checkpoint stores the summarized prefix boundary plus the exact retained
-- tail needed to rebuild the next provider request without replaying the full
-- history. `details_json` is a bounded, provider-neutral facts index.
CREATE TABLE IF NOT EXISTS context_checkpoints (
    checkpoint_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    source_message_count INTEGER NOT NULL CHECK (source_message_count >= 0),
    summary TEXT NOT NULL,
    retained_tail_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(retained_tail_json)),
    details_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(details_json)),
    tokens_before INTEGER NOT NULL DEFAULT 0 CHECK (tokens_before >= 0),
    model_context_window INTEGER NOT NULL DEFAULT 0 CHECK (model_context_window >= 0),
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_context_checkpoints_session_created
    ON context_checkpoints(session_id, created_at DESC, checkpoint_id DESC);

CREATE TABLE IF NOT EXISTS agent_run_events (
    event_id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES agent_runs(run_id) ON DELETE CASCADE,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    iteration INTEGER,
    message TEXT NOT NULL,
    payload_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(payload_json)),
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_agent_run_events_run_created
    ON agent_run_events(run_id, created_at);

-- Delete-path index for the sessions FK cascade: deleting a session runs
-- `DELETE FROM agent_run_events WHERE session_id = ?`, and events are the
-- highest-volume audit table (one row per iteration boundary / tool event).
-- Without this every session delete was a full events scan — the only
-- unindexed cascade among the session-rooted tables, so `clear_sessions` and
-- the benchmark hidden-session purge were O(sessions × all events). No reader
-- filters events by session (reads go through idx_agent_run_events_run_created),
-- so the index stays minimal: one leading column, cheapest possible write cost
-- on the insert-heavy path (v51).
CREATE INDEX IF NOT EXISTS idx_agent_run_events_session
    ON agent_run_events(session_id);

-- Age-based retention deletes events with `WHERE created_at < ?` (v68).
-- Without this the sweep full-scans the highest-volume audit table, holding a
-- pool connection for the duration; the session-scoped index above cannot
-- serve the predicate. Runs at gateway startup and on every sweep interval.
CREATE INDEX IF NOT EXISTS idx_agent_run_events_created
    ON agent_run_events(created_at);

-- Name-scoped event reads (v77): the runner's per-run-start prefix check
-- seeks (session_id, name) newest-first, and the decisions-audit read plus
-- the reaper's finished-event probe seek (name) newest-first. The rowid
-- implicit in each index serves the created-at-desc, rowid-desc tie-break
-- when scanned in reverse.
CREATE INDEX IF NOT EXISTS idx_agent_run_events_session_name_created
    ON agent_run_events(session_id, name, created_at);

CREATE INDEX IF NOT EXISTS idx_agent_run_events_name_created
    ON agent_run_events(name, created_at);

CREATE TABLE IF NOT EXISTS agent_command_approvals (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    run_id TEXT NOT NULL REFERENCES agent_runs(run_id) ON DELETE CASCADE,
    tool_call_id TEXT NOT NULL,
    tool_name TEXT NOT NULL,
    command TEXT NOT NULL,
    reason TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('pending', 'approved', 'denied', 'timed_out')),
    requested_at TEXT NOT NULL,
    resolved_at TEXT,
    resolved_by TEXT,
    arguments_json TEXT
);

CREATE INDEX IF NOT EXISTS idx_agent_command_approvals_session_status
    ON agent_command_approvals(session_id, status, requested_at DESC);
CREATE INDEX IF NOT EXISTS idx_agent_command_approvals_run_id
    ON agent_command_approvals(run_id);

------------------------------------------------------------------------------
-- Flight receipts
------------------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS agent_flight_receipts (
    receipt_id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    run_id TEXT NOT NULL CHECK (run_id <> ''),
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    status TEXT NOT NULL CHECK (
        status IN ('running', 'completed', 'failed', 'blocked',
                   'max_iterations', 'llm_error', 'tool_error',
                   'canceled', 'cancelled', 'succeeded')
        -- Deliberately no 'interrupted' (unlike agent_runs.status above):
        -- interrupted is only ever written by the SQL-side recovery sweeps on
        -- agent_runs rows whose process already died; a receipt is written by
        -- a live runner copying its run's terminal status, so it can never
        -- legitimately carry it.
    ),
    outcome_reason TEXT CHECK (
        outcome_reason IS NULL OR outcome_reason IN (
            'approval_denied', 'blocked', 'failed', 'runtime_error',
            'canceled', 'max_iterations', 'llm_error', 'tool_error'
        )
    ),
    channel TEXT,
    user_id TEXT,
    model TEXT,
    trigger TEXT,
    workspace_path TEXT,
    branch_name TEXT,
    base_revision TEXT,
    head_revision TEXT,
    started_at TEXT,
    finished_at TEXT,
    duration_ms INTEGER,
    total_tool_calls INTEGER NOT NULL DEFAULT 0 CHECK (total_tool_calls >= 0),
    verification_count INTEGER NOT NULL DEFAULT 0 CHECK (verification_count >= 0),
    verification_failed_count INTEGER NOT NULL DEFAULT 0 CHECK (verification_failed_count >= 0),
    approval_count INTEGER NOT NULL DEFAULT 0 CHECK (approval_count >= 0),
    approval_denied_count INTEGER NOT NULL DEFAULT 0 CHECK (approval_denied_count >= 0),
    changed_file_count INTEGER NOT NULL DEFAULT 0 CHECK (changed_file_count >= 0),
    -- Full `git diff HEAD` of the agent's workspace changes vs the baseline
    -- commit. Captured so the workspace dir can be torn down post-run without
    -- losing the produced code. Null for runs without an isolated workspace.
    changes_diff TEXT,
    final_response TEXT,
    -- The run's final thinking trace (agent_runs.final_reasoning), surfaced so
    -- the benchmark transcript can show it without the hidden cell session.
    final_reasoning TEXT,
    error TEXT,
    summary TEXT,
    prompt_tokens INTEGER NOT NULL DEFAULT 0 CHECK (prompt_tokens >= 0),
    completion_tokens INTEGER NOT NULL DEFAULT 0 CHECK (completion_tokens >= 0),
    total_tokens INTEGER NOT NULL DEFAULT 0 CHECK (total_tokens >= 0),
    metadata_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(metadata_json)),
    thread_id TEXT NOT NULL,
    route_mode TEXT,
    requested_agent TEXT,
    selected_agent TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_agent_flight_receipts_session_updated
    ON agent_flight_receipts(session_id, updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_agent_flight_receipts_kind_status
    ON agent_flight_receipts(kind, status, updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_agent_flight_receipts_thread_route
    ON agent_flight_receipts(thread_id, route_mode, selected_agent, updated_at DESC);
-- Unfiltered flight-receipt listings order by updated_at with no leading
-- equality column — before v48 that plan was a full table scan plus a TEMP
-- B-TREE sort on every list page. This index makes it an ordered index scan.
CREATE INDEX IF NOT EXISTS idx_agent_flight_receipts_updated
    ON agent_flight_receipts(updated_at DESC);

CREATE TABLE IF NOT EXISTS agent_flight_tool_calls (
    receipt_id TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    iteration INTEGER,
    tool_name TEXT NOT NULL,
    arguments_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(arguments_json)),
    result_text TEXT,
    success INTEGER,
    started_at TEXT,
    finished_at TEXT,
    PRIMARY KEY (receipt_id, ordinal),
    FOREIGN KEY (receipt_id) REFERENCES agent_flight_receipts(receipt_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS agent_flight_command_approvals (
    receipt_id TEXT NOT NULL,
    approval_id TEXT NOT NULL,
    command TEXT NOT NULL,
    reason TEXT,
    status TEXT NOT NULL CHECK (status IN ('pending', 'approved', 'denied', 'timed_out')),
    requested_at TEXT NOT NULL,
    resolved_at TEXT,
    resolved_by TEXT,
    latency_ms INTEGER,
    PRIMARY KEY (receipt_id, approval_id),
    FOREIGN KEY (receipt_id) REFERENCES agent_flight_receipts(receipt_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS agent_flight_verifications (
    receipt_id TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    command TEXT NOT NULL,
    success INTEGER NOT NULL,
    exit_code INTEGER,
    output TEXT,
    executed_at TEXT NOT NULL,
    PRIMARY KEY (receipt_id, ordinal),
    FOREIGN KEY (receipt_id) REFERENCES agent_flight_receipts(receipt_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS agent_flight_files (
    receipt_id TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    path TEXT NOT NULL,
    change_kind TEXT NOT NULL,
    PRIMARY KEY (receipt_id, ordinal),
    FOREIGN KEY (receipt_id) REFERENCES agent_flight_receipts(receipt_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS agent_flight_events (
    receipt_id TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    event_id TEXT,
    name TEXT NOT NULL,
    iteration INTEGER,
    message TEXT NOT NULL,
    payload_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(payload_json)),
    created_at TEXT NOT NULL,
    PRIMARY KEY (receipt_id, ordinal),
    FOREIGN KEY (receipt_id) REFERENCES agent_flight_receipts(receipt_id) ON DELETE CASCADE
);

-- Skills activated during a receipt's run. Skill packages remain filesystem-
-- backed; this table stores only the immutable identity used by the run.
CREATE TABLE IF NOT EXISTS agent_flight_skills (
    receipt_id TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    skill_name TEXT NOT NULL,
    package_hash TEXT NOT NULL,
    scope TEXT NOT NULL CHECK (scope IN ('operator', 'benchmark')),
    activated_at TEXT NOT NULL,
    PRIMARY KEY (receipt_id, ordinal),
    FOREIGN KEY (receipt_id) REFERENCES agent_flight_receipts(receipt_id) ON DELETE CASCADE
);

------------------------------------------------------------------------------
-- Benchmarks
------------------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS benchmarks (
    benchmark_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    description TEXT,
    -- The definition's own cell fan-out (how many task cells this suite runs at
    -- once). NULL = the definition holds no opinion and the run inherits
    -- `[gateway.runtime] benchmark_cell_concurrency`. A launch-time override
    -- outranks both, so this column only ever supplies a default.
    cell_concurrency INTEGER,
    version INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

-- A shipped template is installed once per profile. The marker is stamped
-- whether the definition was created or already existed, so a definition the
-- operator later deletes is not resurrected on the next start, while a newly
-- shipped template id is still installed by a new binary.
CREATE TABLE IF NOT EXISTS benchmark_template_installs (
    template_id TEXT PRIMARY KEY,
    installed_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS benchmark_tasks (
    task_id TEXT PRIMARY KEY,
    benchmark_id TEXT NOT NULL REFERENCES benchmarks(benchmark_id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    name TEXT NOT NULL,
    description TEXT,
    prompt TEXT NOT NULL,
    fixture_kind TEXT NOT NULL,
    fixture_ref TEXT,
    allowed_tools_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(allowed_tools_json)),
    allowed_skills_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(allowed_skills_json)),
    verification_commands_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(verification_commands_json)),
    scoring_rules_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(scoring_rules_json)),
    max_iterations INTEGER,
    timeout_seconds INTEGER,
    protected_paths_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(protected_paths_json)),
    command_policy_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(command_policy_json)),
    network_policy_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(network_policy_json)),
    attachments_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(attachments_json)),
    allow_tools_on_image_turns INTEGER NOT NULL DEFAULT 0 CHECK (allow_tools_on_image_turns IN (0, 1)),
    harness_features_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(harness_features_json)),
    render_check_json TEXT CHECK (render_check_json IS NULL OR json_valid(render_check_json)),
    additional_write_roots_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(additional_write_roots_json)),
    turn_text_char_cap INTEGER CHECK (turn_text_char_cap BETWEEN 0 AND 8000000),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_benchmark_tasks_benchmark_ordinal_unique
    ON benchmark_tasks(benchmark_id, ordinal);

CREATE TABLE IF NOT EXISTS benchmark_runs (
    run_id TEXT PRIMARY KEY,
    benchmark_id TEXT NOT NULL REFERENCES benchmarks(benchmark_id) ON DELETE CASCADE,
    status TEXT NOT NULL CHECK (
        -- Run-level status describes completion, not quality. Quality is the
        -- score/passed/failed columns shown alongside the status.
        status IN ('queued', 'running', 'complete', 'partial', 'failed', 'cancelled')
    ),
    target_agents_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(target_agents_json)),
    started_at TEXT NOT NULL,
    finished_at TEXT,
    score REAL NOT NULL DEFAULT 0 CHECK (score >= 0),
    passed INTEGER NOT NULL DEFAULT 0 CHECK (passed >= 0),
    failed INTEGER NOT NULL DEFAULT 0 CHECK (failed >= 0),
    metadata_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(metadata_json)),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    label TEXT,
    -- Definition version this run executed (schema v42): the rerun fidelity
    -- contract — a rerun refuses to re-execute against a different definition
    -- version instead of silently measuring a different benchmark.
    definition_version INTEGER,
    -- Ablation arms (schema v76): runs of one experiment share a group id
    -- and name their lever override, so a paired delta pairs (target, task)
    -- cells across exactly two linked runs.
    ablation_group_id TEXT,
    arm_name TEXT
);

CREATE INDEX IF NOT EXISTS idx_benchmark_runs_benchmark_updated
    ON benchmark_runs(benchmark_id, updated_at DESC);

-- Global recency ordering for the analytics "all benchmarks" view and the
-- bench-query/chat pivot path, which list runs with no `benchmark_id` filter
-- (`list_benchmark_runs` with `benchmark_id IS NULL`). `run_id` is the stable
-- tiebreaker so OFFSET pagination is deterministic; without it ties between
-- runs sharing an `updated_at` could drift across pages.
CREATE INDEX IF NOT EXISTS idx_benchmark_runs_updated
    ON benchmark_runs(updated_at DESC, run_id);

-- Natural uniqueness: a benchmark can be recorded for a given agent set at a
-- given start instant at most once. run_id (UUID) remains the PK/FK/API key;
-- this index rejects true duplicates while still allowing concurrent fan-out to
-- different agent sets, or re-runs at a later instant. target_agents_json is
-- compared as text (serde_json serializes deterministically, so a given Rust
-- Vec<String> always yields identical text).
CREATE UNIQUE INDEX IF NOT EXISTS idx_benchmark_runs_natural_key
    ON benchmark_runs(benchmark_id, started_at, target_agents_json);

CREATE INDEX IF NOT EXISTS idx_benchmark_runs_ablation_group
    ON benchmark_runs(ablation_group_id);

CREATE TABLE IF NOT EXISTS benchmark_task_runs (
    task_run_id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES benchmark_runs(run_id) ON DELETE CASCADE,
    task_id TEXT NOT NULL REFERENCES benchmark_tasks(task_id) ON DELETE CASCADE,
    target_agent TEXT NOT NULL,
    requested_agent TEXT,
    selected_agent TEXT,
    model TEXT,
    provider_type TEXT,
    receipt_id TEXT REFERENCES agent_flight_receipts(receipt_id) ON DELETE SET NULL,
    status TEXT NOT NULL CHECK (
        status IN ('queued', 'running', 'passed', 'failed', 'completed', 'cancelled')
    ),
    score REAL NOT NULL DEFAULT 0 CHECK (score >= 0),
    passed INTEGER NOT NULL DEFAULT 0 CHECK (passed >= 0),
    duration_ms INTEGER,
    tool_call_count INTEGER NOT NULL DEFAULT 0 CHECK (tool_call_count >= 0),
    disallowed_tool_attempt_count INTEGER NOT NULL DEFAULT 0 CHECK (disallowed_tool_attempt_count >= 0),
    verification_count INTEGER NOT NULL DEFAULT 0 CHECK (verification_count >= 0),
    verification_failed_count INTEGER NOT NULL DEFAULT 0 CHECK (verification_failed_count >= 0),
    changed_file_count INTEGER NOT NULL DEFAULT 0 CHECK (changed_file_count >= 0),
    failure_reason TEXT,
    failure_category TEXT CHECK (
        failure_category IS NULL OR failure_category IN ('timeout', 'error', 'mismatch')
    ),
    prompt_tokens INTEGER NOT NULL DEFAULT 0 CHECK (prompt_tokens >= 0),
    completion_tokens INTEGER NOT NULL DEFAULT 0 CHECK (completion_tokens >= 0),
    total_tokens INTEGER NOT NULL DEFAULT 0 CHECK (total_tokens >= 0),
    -- Cache quad (schema v76): agent_runs semantics — DEFAULT 0 with
    -- cache_breakdown_calls as the coverage denominator, so a cell whose
    -- provider reported no breakdown reads as n/a, never a measured 0%.
    cached_input_tokens INTEGER NOT NULL DEFAULT 0 CHECK (cached_input_tokens >= 0),
    cache_write_tokens INTEGER NOT NULL DEFAULT 0 CHECK (cache_write_tokens >= 0),
    cache_miss_tokens INTEGER NOT NULL DEFAULT 0 CHECK (cache_miss_tokens >= 0),
    cache_breakdown_calls INTEGER NOT NULL DEFAULT 0 CHECK (cache_breakdown_calls >= 0),
    -- Frozen at cell finalize against the resolved pricing (NULL = unknown
    -- price — never estimated); pricing_revision records the exact numbers
    -- that produced the cost, the way definition_version freezes the bench.
    estimated_cost_usd REAL CHECK (estimated_cost_usd IS NULL OR estimated_cost_usd >= 0),
    pricing_revision TEXT,
    scoring_details_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(scoring_details_json)),
    -- Human-review verdict (schema v92): NULL = machine-scored — every row that
    -- predates the mode and every task without the `human_review` rule;
    -- 'pending' = ran, awaiting an operator; 'pass'/'fail' = the verdict.
    -- `status` stays the *execution* lifecycle, so a pending cell reads
    -- `completed` rather than a fake pass or fail. The vocabulary is enforced
    -- where verdicts enter (`benchmarks::apply_review`), not by a column CHECK:
    -- a CHECK here would also have to ride the v91 → v92 merge, and SQLite
    -- refuses to drop a CHECK-bearing column in the migration test's rollback.
    review_state TEXT,
    review_note TEXT,
    reviewed_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_benchmark_task_runs_task_id
    ON benchmark_task_runs(task_id);
CREATE INDEX IF NOT EXISTS idx_benchmark_task_runs_receipt_id
    ON benchmark_task_runs(receipt_id);
CREATE UNIQUE INDEX IF NOT EXISTS idx_benchmark_task_runs_run_target_task_unique
    ON benchmark_task_runs(run_id, target_agent, task_id);

CREATE TABLE IF NOT EXISTS benchmark_scorecards (
    scorecard_id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES benchmark_runs(run_id) ON DELETE CASCADE,
    format TEXT NOT NULL,
    content TEXT NOT NULL,
    summary_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(summary_json)),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(run_id, format)
);

------------------------------------------------------------------------------
-- Benchmark run leases: cross-process concurrency coordination
--
-- One row per in-flight benchmark run that currently holds a concurrency slot.
-- The gateway and the CLI are separate processes sharing this DB, so the
-- in-process tokio Semaphore is invisible across the boundary. This table is
-- the single source of truth for "how many runs are live right now".
--
-- Claiming is a count-guarded atomic INSERT under BEGIN IMMEDIATE (see
-- `claim_benchmark_lease`), so two processes can never both read the same
-- live count and both grab a slot. Each lease carries an `expires_at`
-- deadline renewed by a periodic heartbeat; a process that crashes stops
-- beating and its lease is reaped (lazily by the next claim, eagerly by a
-- background sweep). The ceiling N is a parameter to each claim, not encoded
-- in row count, so a runtime resize of `benchmark_max_concurrency` needs no
-- row maintenance here.
------------------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS benchmark_run_leases (
    run_id TEXT PRIMARY KEY REFERENCES benchmark_runs(run_id) ON DELETE CASCADE,
    acquired_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    heartbeat_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_benchmark_leases_expires
    ON benchmark_run_leases(expires_at);

------------------------------------------------------------------------------
-- Grug Swarm run persistence (v21)
-- One row per swarm run launched via POST /swarm. Lets the gateway restore
-- active/completed runs after a restart and lets the desktop reload a swarm
-- snapshot without depending solely on transient SSE events.
------------------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS swarm_runs (
    run_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    goal TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'queued'
        CHECK (status IN ('queued', 'running', 'completed', 'failed', 'cancelled', 'interrupted')),
    worker_count INTEGER NOT NULL DEFAULT 4,
    approval_policy TEXT NOT NULL DEFAULT 'workspace',
    -- Who owns this row's terminal transition. `launch` = created by the
    -- gateway's launch ceremony, which finalizes it through
    -- `finalize_swarm_run` and writes the rollup into `result_json`. `delegated`
    -- = created by the orchestrator for a run that delegated without a launch
    -- (a chat turn's wave, a benchmark cell), where no other site transitions
    -- it — so the delegating run's terminal settle may. Without this marker a
    -- chat-path settle races the launch rollup write on a shared run id.
    origin TEXT NOT NULL DEFAULT 'launch'
        CHECK (origin IN ('launch', 'delegated')),
    started_at TEXT NOT NULL,
    finished_at TEXT,
    result_json TEXT CHECK (result_json IS NULL OR json_valid(result_json)),
    error TEXT
);

CREATE INDEX IF NOT EXISTS idx_swarm_runs_session
    ON swarm_runs(session_id, started_at DESC);

------------------------------------------------------------------------------
-- One row per child (small-Brain) session spawned by a swarm run. The child's
-- own session row carries parent_session_id + wave_index; this table adds the
-- run-level context (which run, child_index, specialist, task, artifact state)
-- so the UI can reconstruct the wave grid from a snapshot.
------------------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS swarm_children (
    run_id TEXT NOT NULL REFERENCES swarm_runs(run_id) ON DELETE CASCADE,
    -- Plain TEXT, deliberately no sessions FK: the child-session lineage is
    -- already carried by sessions.parent_session_id (indexed), and this column
    -- is a read-only projection of it for the wave-grid snapshot. No FK also
    -- means deleting a child session directly can never cascade away the wave
    -- record; the snapshot cell then points at a missing session id, which the
    -- UI surfaces as an ordinary lookup miss.
    child_session_id TEXT NOT NULL,
    wave_index INTEGER NOT NULL DEFAULT 1,
    child_index INTEGER NOT NULL,
    specialist TEXT NOT NULL DEFAULT '',
    task TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'started'
        CHECK (status IN ('started', 'completed', 'failed', 'max_iterations', 'cancelled')),
    artifact_ref TEXT,
    artifact_commit TEXT,
    integration_state TEXT NOT NULL DEFAULT 'pending_review'
        CHECK (integration_state IN ('no_changes', 'pending_review', 'applied', 'conflict', 'discarded')),
    -- v22: per-child live activity state so the desktop survives a reload
    -- mid-run (the operator's tool timeline + pending-approval cards are
    -- otherwise in-memory only and lost on refresh). Both nullable JSON;
    -- NULL means "no activity captured yet".
    tool_timeline_json TEXT
        CHECK (tool_timeline_json IS NULL OR json_valid(tool_timeline_json)),
    pending_approval_json TEXT
        CHECK (pending_approval_json IS NULL OR json_valid(pending_approval_json)),
    -- v60: the child's final OxLoop iteration count, stamped by the
    -- persistence sink from the terminal progress event — the input the
    -- token rollup reads to compute the run's parallelism-quality metric
    -- (critical path + parallel efficiency). NULL = the terminal event was
    -- never seen (crash mid-wave); the metric excludes the child.
    steps INTEGER CHECK (steps IS NULL OR steps >= 0),
    PRIMARY KEY (run_id, child_index)
);

------------------------------------------------------------------------------
-- One row per Brain Router run launched via POST /router. Lets the gateway
-- restore the run after a restart and lets the desktop reload a snapshot
-- without depending solely on transient SSE events. Lighter than swarm_runs —
-- no children, no fan-out: a router run is one classification + one turn.
------------------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS router_runs (
    run_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    message_excerpt TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'running'
        CHECK (status IN ('running', 'completed', 'failed', 'cancelled', 'interrupted')),
    chosen_agent TEXT,
    chosen_role TEXT,
    strategy TEXT,
    confidence REAL,
    rationale TEXT,
    router_tokens INTEGER,
    router_latency_ms INTEGER,
    run_tokens INTEGER,
    run_latency_ms INTEGER,
    error TEXT,
    created_at TEXT NOT NULL,
    finished_at TEXT
);

CREATE INDEX IF NOT EXISTS idx_router_runs_session
    ON router_runs(session_id, created_at DESC);

------------------------------------------------------------------------------
-- Provider connections + profiles (schema v29)
--
-- Providers and model profiles are persisted here, not in the TOML config.
-- A connection owns one endpoint + one API key (the key itself lives in the
-- 0600 secrets.json file store, referenced by api_key_ref); zero or more
-- profiles reference a connection and layer on their own model + behavior.
-- This lets several models (e.g. deepseek-pro + deepseek-flash) share one key.
-- The runtime hydrates these into the in-memory Config at load/reload; the
-- TOML file remains the source for non-provider settings only.
------------------------------------------------------------------------------

------------------------------------------------------------------------------
-- Swarm Crews (saved launch presets, schema v59)
--
-- A named swarm launch configuration: worker roster + per-worker thinking
-- levels, worker slots, approval mode, child sandbox, apply policy, and wave
-- channel. `payload_json` is validated by shared::swarm::SwarmPresetPayload
-- on write (deny-unknown-fields; the full-access/unattended child pair is
-- rejected at save time with the launch route's message). The planner is not
-- frozen — it resolves live at launch, so a Crew survives a deleted profile.
------------------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS swarm_presets (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    payload_json TEXT NOT NULL CHECK (json_valid(payload_json)),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE IF NOT EXISTS provider_connections (
    id TEXT PRIMARY KEY,
    display_name TEXT,
    base_url TEXT NOT NULL,
    api_key_ref TEXT,
    provider_type TEXT CHECK (provider_type IN ('local', 'cloud', 'hybrid')),
    api_mode TEXT NOT NULL DEFAULT 'chat_completions'
        CHECK (api_mode IN ('chat_completions', 'responses', 'disabled')),
    -- How the connection authenticates: 'api_key' (the default — one shared
    -- API-key secret) or 'chatgpt_subscription' (the connection IS the
    -- ChatGPT-plan sign-in: no key, the pinned public API root, and every
    -- profile under it rides the plan Responses route).
    auth_mode TEXT NOT NULL DEFAULT 'api_key'
        CHECK (auth_mode IN ('api_key', 'chatgpt_subscription')),
    timeout_seconds INTEGER NOT NULL DEFAULT 60,
    max_retries INTEGER NOT NULL DEFAULT 3,
    request_options_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(request_options_json)),
    headers_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(headers_json)),
    -- Outbound thinking control: the connection-level default its profiles
    -- inherit. NULL = nothing emitted (no level / no style pin).
    reasoning_effort TEXT CHECK (reasoning_effort IS NULL OR reasoning_effort IN
        ('off', 'minimal', 'low', 'medium', 'high', 'max')),
    thinking_style TEXT CHECK (thinking_style IS NULL OR thinking_style IN
        ('glm_toggle', 'glm_effort', 'qwen_toggle', 'deepseek_thinking',
         'numeric_effort', 'deepseek_model', 'openrouter_effort', 'effort',
         'responses_effort', 'none')),
    secret_configured INTEGER NOT NULL DEFAULT 0 CHECK (secret_configured IN (0, 1)),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE IF NOT EXISTS provider_profiles (
    id TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    -- 1 = `display_name` is the operator's own. 0 = the runtime labels the
    -- profile from its model + role ("deepseek-v4.1-flash · big brain", see
    -- llm-providers' `derived_agent_name`), so renaming the model or switching
    -- the role renames the profile with it.
    display_name_custom INTEGER NOT NULL DEFAULT 0 CHECK (display_name_custom IN (0, 1)),
    connection_id TEXT REFERENCES provider_connections(id) ON DELETE SET NULL,
    -- Inline provider fields. model is always profile-level; base_url/api_key_ref
    -- are only meaningful for profiles with no connection (inline providers).
    base_url TEXT NOT NULL DEFAULT '',
    api_key_ref TEXT,
    model TEXT NOT NULL,
    temperature REAL NOT NULL DEFAULT 0.0,
    timeout_seconds INTEGER NOT NULL DEFAULT 60,
    max_retries INTEGER NOT NULL DEFAULT 3,
    provider_type TEXT CHECK (provider_type IN ('local', 'cloud', 'hybrid')),
    api_mode TEXT NOT NULL DEFAULT 'chat_completions'
        CHECK (api_mode IN ('chat_completions', 'responses', 'disabled')),
    -- How the profile authenticates: 'api_key' resolves an API-key secret
    -- (the default, unchanged behavior); 'chatgpt_subscription' rides the
    -- ChatGPT-plan Responses route with the sign-in credential store and
    -- must carry no api_key_ref.
    auth_mode TEXT NOT NULL DEFAULT 'api_key'
        CHECK (auth_mode IN ('api_key', 'chatgpt_subscription')),
    experimental_text_tool_protocol INTEGER NOT NULL DEFAULT 0 CHECK (experimental_text_tool_protocol IN (0, 1)),
    recover_leaked_tool_calls INTEGER NOT NULL DEFAULT 0 CHECK (recover_leaked_tool_calls IN (0, 1)),
    vision INTEGER NOT NULL DEFAULT 0 CHECK (vision IN (0, 1)),
    fallback_providers_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(fallback_providers_json)),
    request_options_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(request_options_json)),
    headers_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(headers_json)),
    -- Outbound thinking control: profile-level level + style pin. NULL inherits
    -- the connection's value (then resolves by host/model); NULL emits nothing.
    reasoning_effort TEXT CHECK (reasoning_effort IS NULL OR reasoning_effort IN
        ('off', 'minimal', 'low', 'medium', 'high', 'max')),
    thinking_style TEXT CHECK (thinking_style IS NULL OR thinking_style IN
        ('glm_toggle', 'glm_effort', 'qwen_toggle', 'deepseek_thinking',
         'numeric_effort', 'deepseek_model', 'openrouter_effort', 'effort',
         'responses_effort', 'none')),
    secret_configured INTEGER NOT NULL DEFAULT 0 CHECK (secret_configured IN (0, 1)),
    -- Behavior
    max_iterations INTEGER NOT NULL DEFAULT 64,
    max_history_window INTEGER NOT NULL DEFAULT 40,
    max_tool_output_chars INTEGER NOT NULL DEFAULT 4000,
    compact_mode INTEGER NOT NULL DEFAULT 0 CHECK (compact_mode IN (0, 1)),
    tool_use_policy TEXT NOT NULL DEFAULT 'required_for_workspace_tasks'
        CHECK (tool_use_policy IN ('auto', 'required_for_workspace_tasks')),
    inline_images INTEGER NOT NULL DEFAULT 1 CHECK (inline_images IN (0, 1)),
    system_prompt_ids_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(system_prompt_ids_json)),
    role TEXT NOT NULL DEFAULT 'big' CHECK (role IN ('big', 'small')),
    ordinal INTEGER NOT NULL DEFAULT 0,
    -- 1 = the profile is archived: it stops being OFFERED (the composer's
    -- model picker hides it, automatic selection skips it) while the row, its
    -- id, and its model string survive — so runs, logs, and artifacts already
    -- recorded against it keep resolving. The operator's answer to a model the
    -- upstream retired. Never written by a profile save: the archive route owns
    -- this column, so re-saving a form cannot resurrect or re-hide a model.
    archived INTEGER NOT NULL DEFAULT 0 CHECK (archived IN (0, 1)),
    -- Explicit context window (tokens) for the profile's model. NULL = resolve
    -- via the built-in model catalog, falling back to the global config window.
    -- No CHECK constraint: validity (> 0) is enforced where the value is set
    -- (config validation, gateway upsert), keeping the column droppable for
    -- migration-chain tests.
    context_window_tokens INTEGER,
    -- Per-profile streaming runaway-output budget (chars). NULL = the
    -- built-in 1,000,000-char guard. No CHECK constraint: validity (>= 1000)
    -- is enforced where the value is set (config validation, gateway
    -- upsert), keeping the column droppable for migration-chain tests.
    stream_output_char_cap INTEGER,
    -- Per-profile stream-stall budget (seconds): the longest a streaming
    -- response may produce keep-alives without model output before the
    -- stream is reaped. NULL = the built-in 600 s watch. Same no-CHECK
    -- rule as the cap: validity (>= 30) is enforced app-side.
    stream_stall_seconds INTEGER,
    turn_text_char_cap INTEGER CHECK (turn_text_char_cap BETWEEN 0 AND 8000000),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE INDEX IF NOT EXISTS idx_provider_profiles_connection
    ON provider_profiles(connection_id);

------------------------------------------------------------------------------
-- Prompt assets
------------------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS prompt_assets (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('system', 'runtime')),
    display_name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    body TEXT NOT NULL,
    source_path TEXT,
    built_in INTEGER NOT NULL DEFAULT 0 CHECK (built_in IN (0, 1)),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE INDEX IF NOT EXISTS idx_prompt_assets_kind
    ON prompt_assets(kind, built_in, display_name);

------------------------------------------------------------------------------
-- Recovery / harness profiles
------------------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS recovery_profiles (
    id TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    routes_json TEXT NOT NULL CHECK (json_valid(routes_json)),
    source_path TEXT,
    built_in INTEGER NOT NULL DEFAULT 0 CHECK (built_in IN (0, 1)),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE IF NOT EXISTS recovery_settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    active_profile_id TEXT REFERENCES recovery_profiles(id) ON DELETE SET NULL,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE INDEX IF NOT EXISTS idx_recovery_profiles_built_in
    ON recovery_profiles(built_in, display_name, id);

------------------------------------------------------------------------------
-- Skill enable/disable overrides 
--
-- Skills are filesystem-only packages (no content mirror); this table stores
-- the one piece of per-skill state the operator manages — whether a discovered
-- skill is enabled. Keyed by scope + name so a user can disable a bundled
-- skill without touching a same-named workspace skill. Absent row ⇒ enabled
-- (the default-on contract).
------------------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS skill_overrides (
    scope      TEXT NOT NULL CHECK (scope IN ('bundled','user','workspace')),
    name       TEXT NOT NULL,
    enabled    INTEGER NOT NULL DEFAULT 1,  -- 0 = operator-disabled
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY (scope, name)
);

------------------------------------------------------------------------------
-- Operator message feedback 
--
-- Durable per-message positive/negative rating with an optional free-text
-- note, one row per (session, message). `put` upserts: it preserves
-- `created_at`, replaces the rating, and — matching the feedback semantics — an
-- omitted note clears the previous one. `updated_at` never moves backward.
-- No secondary index here: the PK (session_id, message_id) already leads with
-- session_id, so every session-scoped read/cascade is served by the PK — a
-- session-only index would be a pure write-cost duplicate (v51 dropped the
-- one that existed for exactly that reason). Feedback volume is tiny (operator
-- ratings), so the created_at ordering sort on the list read is negligible.
-- Message ids come from the `messages` table; the FK keeps feedback from
-- outliving the message or the session.
------------------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS message_feedback (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    rating     TEXT NOT NULL CHECK (rating IN ('positive','negative')),
    note       TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (session_id, message_id)
);

------------------------------------------------------------------------------
-- Session-level operator feedback 
--
-- `/feedback <text>` records a durable entry with no model turn; the operator
-- surfaces list it newest-first. The text is stored verbatim (edge-trimmed
-- only) and never enters the model's context.
------------------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS session_feedback (
    id         TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    text       TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_session_feedback_session_created_at
    ON session_feedback(session_id, created_at, id);

------------------------------------------------------------------------------
-- Global prompt drafts
--
-- Operator-authored reusable prompt snippets recalled from the composer (the
-- `#`-triggered picker or the Drafts modal) and inserted as message text.
-- Global for now — no session/project FK; `tags_json` is the hook for the
-- planned group-by-project menu.
------------------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS prompt_drafts (
    id         TEXT PRIMARY KEY,
    title      TEXT NOT NULL,
    body       TEXT NOT NULL,
    tags_json  TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(tags_json)),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE INDEX IF NOT EXISTS idx_prompt_drafts_updated
    ON prompt_drafts(updated_at DESC, id);

------------------------------------------------------------------------------
-- Durable wave notes
--
-- The swarm wave board persisted at wave drain: sibling coordination notes
-- and operator steers survive the wave so the operator's board read (#747)
-- shows a completed run's trail. One row per note, keyed by session + wave
-- + seq. Written once at drain (idempotent delete-then-insert per wave).
------------------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS swarm_wave_notes (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    wave       INTEGER NOT NULL,
    seq        INTEGER NOT NULL,
    author     TEXT NOT NULL,
    message    TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_swarm_wave_notes_session
    ON swarm_wave_notes(session_id, wave, seq);

------------------------------------------------------------------------------
-- Canvas panel tabs
--
-- The durable rows behind the desktop Canvas panel and the agent's `canvas`
-- tool: one row per open surface (a loopback browser view, a generated HTML
-- doc, a markdown/image/pdf/file artifact). Tabs survive restarts and
-- late-joining clients re-list them from the snapshot route. `url` is set on
-- browser tabs only; `content_path` on artifact tabs — workspace-relative
-- under .oxagent/canvas/<session>/ where the displayed bytes live. Retention
-- (per-session tab cap) is enforced in the service, not SQL. Cascade on
-- session delete, like every session-scoped table.
------------------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS canvas_tabs (
    id           TEXT PRIMARY KEY,
    session_id   TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    kind         TEXT NOT NULL,
    title        TEXT NOT NULL,
    url          TEXT,
    content_path TEXT,
    source       TEXT NOT NULL DEFAULT 'agent',
    created_at   TEXT NOT NULL,
    updated_at   TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_canvas_tabs_session_created
    ON canvas_tabs(session_id, created_at, id);

------------------------------------------------------------------------------
-- Session goals (goal mode)
--
-- The durable target rows behind goal mode: one goal per session (lifecycle
-- status, optional token budget, usage counters, continuation iteration),
-- an append-only change log, and the completion-verifier verdicts. The
-- objective text is mirrored into `oxagent.objective` session metadata by
-- the goal service so the stable-brief injection keeps its prefix-cache
-- semantics; these rows are the source of truth for everything else.
-- One goal row per session; cascade on session delete, like every
-- session-scoped table.
------------------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS session_goals (
    session_id            TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
    objective             TEXT NOT NULL,
    title                 TEXT,
    status                TEXT NOT NULL DEFAULT 'active' CHECK (
                              status IN ('active', 'paused', 'budget_limited', 'complete')),
    token_budget          INTEGER,
    tokens_used           INTEGER NOT NULL DEFAULT 0 CHECK (tokens_used >= 0),
    time_used_seconds     INTEGER NOT NULL DEFAULT 0 CHECK (time_used_seconds >= 0),
    iteration             INTEGER NOT NULL DEFAULT 0 CHECK (iteration >= 0),
    last_run_id           TEXT,
    last_run_status       TEXT,
    last_accounted_run_id TEXT,
    consecutive_failures  INTEGER NOT NULL DEFAULT 0 CHECK (consecutive_failures >= 0),
    consecutive_verifier_failures INTEGER NOT NULL DEFAULT 0 CHECK (consecutive_verifier_failures >= 0),
    -- Consecutive completion-verifier **rejects** — a judgement the work is
    -- not done, distinct from the infra-failure counter above and from the
    -- run-failure streak. Auto-pauses on its own threshold, so a productive
    -- but unsatisfiable goal cannot loop unbounded.
    consecutive_verdict_rejects INTEGER NOT NULL DEFAULT 0 CHECK (
                              consecutive_verdict_rejects >= 0),
    -- Consecutive `max_iterations` terminal windows — the streak the drain's
    -- soft park counts ("N windows without a completion"). A completed window
    -- resets it; the failure streak cannot stand in because a window that
    -- lands commits reads as success.
    consecutive_window_cycles INTEGER NOT NULL DEFAULT 0 CHECK (
                              consecutive_window_cycles >= 0),
    -- Why the goal is parked (NULL when it is not) — the structured code the
    -- desktop card maps to a reason-aware action set, plus its human sentence
    -- and the park instant.
    paused_reason         TEXT CHECK (
                              paused_reason IS NULL OR paused_reason IN (
                                  'operator', 'operator_stop', 'iteration_cap',
                                  'failure_threshold', 'verifier_unavailable',
                                  'reject_streak', 'window_cycling', 'seeded')),
    paused_detail         TEXT,
    paused_at             TEXT,
    -- Per-goal continuation cap; NULL = [goal] max_iterations. An operator
    -- resume of a cap-parked goal grants another window here.
    iteration_ceiling     INTEGER CHECK (
                              iteration_ceiling IS NULL OR iteration_ceiling > 0),
    resume_count          INTEGER NOT NULL DEFAULT 0 CHECK (resume_count >= 0),
    auto_resume_count     INTEGER NOT NULL DEFAULT 0 CHECK (auto_resume_count >= 0),
    created_at            TEXT NOT NULL,
    updated_at            TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS session_goal_events (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id   TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    kind         TEXT NOT NULL,
    payload_json TEXT NOT NULL DEFAULT '{}',
    created_at   TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_session_goal_events_session
    ON session_goal_events(session_id, id);

CREATE TABLE IF NOT EXISTS session_goal_verifications (
    id          TEXT PRIMARY KEY,
    session_id  TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    iteration   INTEGER NOT NULL CHECK (iteration >= 0),
    run_id      TEXT,
    passed      INTEGER NOT NULL CHECK (passed IN (0, 1)),
    reason      TEXT NOT NULL,
    next_action TEXT,
    -- Who passed judgement: the completion verifier, the operator's Mark
    -- complete, or the finished checklist. Operator rows leave run_id NULL,
    -- so an acceptance can never suppress a future verification of a run.
    source      TEXT NOT NULL DEFAULT 'verifier' CHECK (
                    source IN ('verifier', 'operator', 'checklist')),
    created_at  TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_session_goal_verifications_session
    ON session_goal_verifications(session_id, created_at, id);

-- Paired devices: one row per credential the
-- operator minted through the pairing claim. Tokens are stored only as
-- SHA-256 hex (`token_hash`) — the raw token is shown once at claim time and
-- never persisted. Revocation is soft (`revoked_at`), so a kicked device is
-- auditable; the gateway's in-memory registry drops it immediately.
CREATE TABLE IF NOT EXISTS devices (
    device_id    TEXT PRIMARY KEY,
    name         TEXT NOT NULL,
    token_hash   TEXT NOT NULL UNIQUE,
    created_at   TEXT NOT NULL,
    last_seen_at TEXT,
    last_ip      TEXT,
    revoked_at   TEXT
);


-- Web-push subscriptions (ZCode phone-parity Phase 2): one row per browser
-- push endpoint a client subscribed with. `device_id` ties the subscription
-- to the paired device that created it (NULL = a master-token client, e.g.
-- the desktop shell); a kicked device's subscriptions are deleted with it.
-- The `auth`/`p256dh` keys are the browser-generated encryption secrets —
-- usable only for payloads this gateway encrypts, never reversible into
-- anything else.
CREATE TABLE IF NOT EXISTS push_subscriptions (
    endpoint     TEXT PRIMARY KEY,
    device_id    TEXT,
    p256dh       TEXT NOT NULL,
    auth         TEXT NOT NULL,
    user_agent   TEXT,
    created_at   TEXT NOT NULL,
    last_push_at TEXT
);

CREATE INDEX IF NOT EXISTS idx_push_subscriptions_device
    ON push_subscriptions(device_id);

INSERT OR REPLACE INTO schema_migrations (version) VALUES (107);
