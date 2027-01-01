use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use crate::RunSectionSize;
use r2d2::Pool;
use r2d2_sqlite::SqliteConnectionManager;
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{de::DeserializeOwned, Serialize};
use shared::error::{Error, Result};
use shared::types::{
    AgentCommandApproval, AgentCommandApprovalStatus, ContextCheckpoint, MessageAttachment,
    MessageRole, ToolCall, ToolResult,
};
use shared::SessionWorkerState;

use crate::{
    AgentCompressedSummaryRecord, AgentRunEventRecord, AgentRunEventRow, AgentRunRecord,
    AgentRunStepRecord, AgentStepStreamTiming, AgentUsageCaptureFrame, BenchmarkDefinition,
    BenchmarkRun, BenchmarkRunQuery, BenchmarkScorecard, BenchmarkTask, BenchmarkTaskRun,
    BenchmarkUsageModelDayRow, ChecklistItem, ChecklistStatus, CompactionReason, DeviceRecord,
    FeedbackRating, FlightCommandApproval, FlightEvent, FlightFile, FlightReceipt,
    FlightReceiptQuery, FlightSkill, FlightToolCall, FlightVerification, InboxItem, InboxStatus,
    Message, MessageFeedback, MessageSearchHit, MessageSummaryMessage, PromptDraft,
    PushSubscriptionRecord, RunCacheQuad, ScheduledTask, ScheduledTaskDelivery,
    SessionDecodeTotalsRow, SessionFeedback, SessionGuidance, SessionId, SessionMessageSummary,
    SessionMetadata, SessionModelUsageRow, Timestamp, UsageModelDayRow, UsageStatusRow,
    WorkerStatus,
};

const WORK_STATE_KEY: &str = "oxagent.work_state";

/// The CHECK-covered status columns (`agent_runs.status`,
/// `agent_flight_receipts.status`) store the one-L canonical spelling; callers
/// speak both (the run enum's wire label is two-L), so every status bind
/// normalizes before the write. Both spellings stay CHECK-storable for rows
/// written before this boundary existed.
pub(crate) fn normalize_stored_status(status: &str) -> &str {
    if status == "cancelled" {
        "canceled"
    } else {
        status
    }
}

type WorkerStateRow = (
    Option<String>,
    String,
    i64,
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
);

type PoolSlot = Arc<RwLock<Option<Arc<Pool<SqliteConnectionManager>>>>>;

#[derive(Debug, Clone)]
pub struct SqliteMemoryStore {
    path: PathBuf,
    pool: PoolSlot,
}

/// Shared row mapper for the `sessions` metadata projection used by
/// `read_session_metadata` and `read_all_session_metadata`. Column order is the
/// canonical `read_session_metadata` SELECT (id first, then metadata fields).
fn session_metadata_row_mapper(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<(String, SessionMetadata)> {
    Ok((
        row.get(0)?,
        SessionMetadata {
            created_at: parse_timestamp(&row.get::<_, String>(1)?)?,
            updated_at: parse_timestamp(&row.get::<_, String>(2)?)?,
            title: row.get(3)?,
            channel: row.get(4)?,
            metadata: parse_json_map(&row.get::<_, String>(5)?)?,
            parent_session_id: row.get(6)?,
            wave_index: row.get(7)?,
        },
    ))
}

/// A malformed `prompt_section_sizes_json` blob degrades to an empty list —
/// the run row must survive a size blob it cannot parse, exactly as it
/// survives unknown config keys.
fn parse_run_section_sizes(json: String) -> Vec<RunSectionSize> {
    serde_json::from_str(&json).unwrap_or_default()
}

fn agent_run_row_mapper(row: &rusqlite::Row<'_>) -> rusqlite::Result<AgentRunRecord> {
    Ok(AgentRunRecord {
        run_id: row.get(0)?,
        session_id: row.get(1)?,
        channel: row.get(2)?,
        user_id: row.get(3)?,
        model: row.get(4)?,
        status: row.get(5)?,
        started_at: parse_timestamp(&row.get::<_, String>(6)?)?,
        finished_at: opt_parsed_timestamp(row.get(7)?)?,
        final_response: row.get(8)?,
        final_reasoning: row.get(9)?,
        error: row.get(10)?,
        total_tool_calls: row.get::<_, i64>(11)? as usize,
        prompt_tokens: row.get::<_, i64>(12)? as usize,
        completion_tokens: row.get::<_, i64>(13)? as usize,
        total_tokens: row.get::<_, i64>(14)? as usize,
        reported_reasoning_tokens: row.get::<_, i64>(15)? as u64,
        reasoning_tokens_complete: row.get::<_, i64>(16)? != 0,
        estimated_reasoning_tokens: row.get::<_, i64>(17)? as u64,
        usage_source: row.get(18)?,
        provider_attempts: row.get::<_, Option<i64>>(19)?.map(|value| value as usize),
        provider_retry_count: row.get::<_, Option<i64>>(20)?.map(|value| value as usize),
        provider_attempts_complete: row.get::<_, i64>(21)? != 0,
        thread_id: row.get(22)?,
        route_mode: row.get(23)?,
        requested_agent: row.get(24)?,
        selected_agent: row.get(25)?,
        cached_input_tokens: row.get::<_, i64>(26)? as u64,
        cache_write_tokens: row.get::<_, i64>(27)? as u64,
        cache_miss_tokens: row.get::<_, i64>(28)? as u64,
        cache_breakdown_calls: row.get::<_, i64>(29)? as u64,
        reasoning_effort: row.get(30)?,
        thinking_style: row.get(31)?,
        harness_snapshot_id: row.get(32)?,
        final_message_id: row.get(33)?,
        prompt_section_sizes: parse_run_section_sizes(row.get(34)?),
        tool_surface_bytes: row.get::<_, Option<i64>>(35)?.map(|value| value as usize),
        steps: Vec::new(),
        events: Vec::new(),
        command_approvals: Vec::new(),
    })
}

/// Default upper bound on simultaneous pooled SQLite connections. The pool will
/// hand out fewer under low concurrency; this only caps the worst case.
const SQLITE_POOL_MAX_SIZE: u32 = 8;

/// Checkout waits at or past this are logged (see `SqliteMemoryStore::conn`).
/// A pooled SQLite checkout is microseconds when a connection is free; a
/// millisecond-scale wait means every connection was busy — the number that
/// sizes contention.
const CHECKOUT_WARN: std::time::Duration = std::time::Duration::from_millis(1);

/// Per-connection capacity for rusqlite's prepared-statement LRU cache. The
/// workspace compiles ~100 named SQL blocks; 50 leaves headroom for the working
/// set across reads and writes so the hot statements stay compiled between
/// calls. Prepared statements cache only the compiled query plan (SQLite
/// bytecode), never result data, so reads always see live state. Schema is
/// applied exclusively at boot (`initialize()`), so a cached plan can never
/// reference stale schema during steady-state operation.
const PREPARED_STATEMENT_CACHE_CAPACITY: usize = 50;

#[cfg(all(test, unix))]
mod private_mode_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// The transcript DB is created owner-only. A file created under the usual
    /// 022 umask would be 0644 and stay that way, exposing every stored
    /// conversation to any other account on the host.
    #[test]
    fn the_database_is_owner_only_from_creation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state").join("memory.db");
        let _store = SqliteMemoryStore::new(&path).expect("store builds");
        let file_mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o600, "database file is owner-only");
        let dir_mode = std::fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700, "its directory is owner-only");
    }
}

impl SqliteMemoryStore {
    pub fn new(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        // Convert the database to WAL before the pool builds. r2d2 creates its
        // initial connections concurrently, and the WAL conversion takes an
        // exclusive lock that does not honor busy_timeout — racing connections
        // fail their PRAGMA batch (observed live: `ERROR r2d2: database is
        // locked` on every fresh-database boot). One sequential open sets the
        // (persistent) journal mode, so every pooled connection's
        // journal_mode pragma is a no-op afterwards.
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                // The transcript DB holds whole conversations and tool output,
                // so it and its directory are owner-only from creation: a file
                // created under a default umask stays world-readable for its
                // whole life, which is what a shared host sees.
                shared::private_fs::ensure_private_dir(parent)?;
            }
        }
        shared::private_fs::ensure_private_file(&path).map_err(|error| {
            Error::Memory(format!(
                "failed to restrict SQLite database permissions: {error}"
            ))
        })?;
        let warm = Connection::open(&path).map_err(|err| {
            Error::Memory(format!("Failed to open SQLite database for warm-up: {err}"))
        })?;
        warm.execute_batch(&sql("open_connection_pragmas", &[]))
            .map_err(|err| {
                Error::Memory(format!("Failed to apply SQLite connection pragmas: {err}"))
            })?;
        drop(warm);
        // `with_init` runs once per underlying connection at creation, before
        // the pool's `on_acquire` customizer. Enabling the cache here is what
        // makes `prepare_cached` reuse compiled plans; it has no effect on the
        // `Connection::execute`/`prepare` path (which re-prepares every call).
        let manager = SqliteConnectionManager::file(&path).with_init(|conn| {
            conn.set_prepared_statement_cache_capacity(PREPARED_STATEMENT_CACHE_CAPACITY);
            Ok(())
        });
        let pool = Pool::builder()
            .max_size(SQLITE_POOL_MAX_SIZE)
            // Deliberately NO `min_idle`: r2d2 resolves an unset `min_idle`
            // to `max_size` and pre-opens every connection synchronously
            // inside `Pool::new` (`establish_idle_connections`), so this
            // pool boots with `SQLITE_POOL_MAX_SIZE` warm handles and keeps
            // them warm. Floors below that are not viable here: a zero
            // floor fails concurrent first-acquires with SQLITE_CANTOPEN.
            // `close_pool` closes every warm handle before
            // `initialize_from_existing` moves an unbridgeable database
            // aside, so no handle survives to touch a moved inode. The
            // eight warm handles at boot are the accepted cost of the burst
            // path.
            .min_idle(None)
            .connection_customizer(Box::new(SqliteConnectionCustomizer))
            .build(manager)
            .map_err(|err| {
                Error::Memory(format!("Failed to build SQLite connection pool: {err}"))
            })?;
        Ok(Self {
            path,
            pool: Arc::new(RwLock::new(Some(Arc::new(pool)))),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The write-ahead log companion file (`<path>-wal`).
    pub(crate) fn wal_file_path(&self) -> PathBuf {
        PathBuf::from(format!("{}-wal", self.path.display()))
    }

    fn pool(&self) -> Result<Arc<Pool<SqliteConnectionManager>>> {
        self.pool
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .ok_or_else(|| {
                Error::Memory(
                    "SQLite pool is closed for schema backup; restart the process to rebuild"
                        .to_string(),
                )
            })
    }

    fn close_pool(&self) {
        let retired = self
            .pool
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        drop(retired);
    }

    /// Borrow a pooled connection. The manager's connection customizer applies
    /// the per-checkout PRAGMAs (`checkout_connection_pragmas`) on every
    /// acquire.
    ///
    /// Checkout wait is the one latency a pool hides from its callers: when
    /// every connection is busy the acquire blocks, and the caller cannot tell
    /// the wait from its own query time. Under `debug` (or with
    /// `OXAGENT_SQLITE_CHECKOUT_DEBUG=1`, which also turns the timing on for a
    /// non-debug build) a wait past `CHECKOUT_WARN` is logged with its
    /// duration, so contention can be sized before anything is changed in
    /// response to it. The `enabled!` gate keeps the two clock reads off the
    /// hot path when nobody is listening.
    fn conn(&self) -> Result<r2d2::PooledConnection<SqliteConnectionManager>> {
        let pool = self.pool()?;
        let timing = tracing::enabled!(tracing::Level::DEBUG)
            || std::env::var_os("OXAGENT_SQLITE_CHECKOUT_DEBUG").is_some_and(|value| value != "0");
        let started = timing.then(std::time::Instant::now);
        let connection = pool
            .get()
            .map_err(|err| Error::Memory(format!("Failed to acquire SQLite connection: {err}")))?;
        if let Some(started) = started {
            let waited = started.elapsed();
            if waited >= CHECKOUT_WARN {
                tracing::debug!(
                    waited_ms = waited.as_secs_f64() * 1000.0,
                    idle = pool.state().idle_connections,
                    "sqlite checkout waited"
                );
            }
        }
        Ok(connection)
    }

    /// Ensure the on-disk schema is at the current version. Runs once at boot
    /// via [`Self::initialize`]; the per-call re-checks were removed from
    /// individual query methods because the schema version is stable for the
    /// lifetime of the process.
    pub fn initialize(&self) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }

        if self.path.exists() {
            let conn = self.conn()?;
            let version = current_schema_version(&conn)?;
            if version == SQLITE_SCHEMA_VERSION {
                // Schema is current — still run `optimize` so the query planner
                // refreshes its per-index statistics from recent usage. SQLite
                // recommends running it periodically (roughly once per open);
                // it is cheap and keeps read plans healthy as data grows.
                import_builtin_prompt_assets(&conn)?;
                import_builtin_recovery_profiles(&conn)?;
                optimize_database(&conn)?;
                return Ok(());
            }
            if version > SQLITE_SCHEMA_VERSION {
                return Err(schema_upgrade_error(
                    version,
                    &self.path,
                    "the database was created by a newer OxAgent version",
                ));
            }
            if version != 0 || has_any_tables(&conn)? {
                drop(conn);
                return self.initialize_from_existing(version);
            }
        }

        let mut conn = self.conn()?;
        initialize_schema(&mut conn)?;
        import_builtin_prompt_assets(&conn)?;
        import_builtin_recovery_profiles(&conn)?;
        optimize_database(&conn)
    }

    /// Bring an existing, below-current database up to `SQLITE_SCHEMA_VERSION`.
    ///
    /// Runs registered forward migrations while a `(from, sql)` entry exists for
    /// the current version. If the chain stops short of the target — i.e. the
    /// version was bumped without a covering migration — the database is backed
    /// up to `<path>.bak.v<old>` and this returns an error. The next process
    /// start sees no file and rebuilds fresh. We never rebuild in place here:
    /// this store closes its pool and refuses further checkouts, and its
    /// connection pool could not be repointed at a freshly created file.
    fn initialize_from_existing(&self, mut version: i64) -> Result<()> {
        {
            let mut conn = self.conn()?;
            while version < SQLITE_SCHEMA_VERSION {
                let merge_sql = if version == 28 && provider_profiles_has_prompt_ids(&conn)? {
                    Some(PROMPT_ASSETS_CURRENT_SCHEMA)
                } else {
                    schema_merge_for(version)
                };
                let Some(sql) = merge_sql else {
                    break;
                };
                apply_merge(&mut conn, version, version + 1, sql)?;
                version += 1;
            }
            if version == SQLITE_SCHEMA_VERSION {
                import_builtin_prompt_assets(&conn)?;
                import_builtin_recovery_profiles(&conn)?;
            }
            optimize_database(&conn)?;
        }
        if version == SQLITE_SCHEMA_VERSION {
            return Ok(());
        }

        self.move_unbridgeable_to_backup(version)
    }

    fn move_unbridgeable_to_backup(&self, version: i64) -> Result<()> {
        // Close the pool so every SQLite handle and WAL/SHM sidecar is
        // released (Windows forbids renaming an open database), then
        // preserve the old file and ask for a restart.
        self.close_pool();
        let backup = self.path.with_extension(format!(
            "{}.bak.v{version}",
            self.path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("db")
        ));
        rename_closed_database(&self.path, &backup)?;
        Err(schema_upgrade_error(
            version,
            &self.path,
            &format!(
                "no migration bridges to the current schema; the database was \
                 backed up to '{}' and will be rebuilt on the next start",
                backup.display()
            ),
        ))
    }

    pub fn schema_version(&self) -> Result<i64> {
        let conn = self.conn()?;
        current_schema_version(&conn)
    }

    /// List consult runs whose Big Brain answered on a child session of
    /// `parent_session_id` (the Small Brain's session). Consult runs are the
    /// agent runs with `channel = 'consult'` on child sessions linked back
    /// through `sessions.parent_session_id` (set by
    /// `AgentPool::create_consult_session`). Newest first; `limit` caps the
    /// page. Row-only (no steps/events) — the operator read-projection needs
    /// the summary, not the full trajectory.
    pub fn list_consult_runs(
        &self,
        parent_session_id: &SessionId,
        limit: usize,
    ) -> Result<Vec<AgentRunRecord>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("list_consult_runs", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(
                params![parent_session_id, limit as i64],
                agent_run_row_mapper,
            )
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    /// Reset always-on workers left in a transient state (`running` /
    /// `planning`) by a gateway crash or restart back to `idle`. The worker
    /// tick loop skips `running`/`planning` sessions and the operator `/run`
    /// action only un-blocks `blocked`, so without this a crashed worker is
    /// wedged until someone edits the DB. Returns the number of rows reset.
    /// Called once on gateway startup, after `recover_interrupted_agent_runs`.
    pub fn reset_running_worker_state(&self) -> Result<usize> {
        let conn = self.conn()?;
        conn.execute(&sql("reset_running_worker_state", &[]), params![])
            .map_err(sqlite_err)
    }

    pub fn list_pending_command_approvals(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<AgentCommandApproval>> {
        let conn = self.conn()?;
        read_pending_command_approvals(&conn, session_id)
    }
}

fn rename_closed_database(from: &Path, to: &Path) -> Result<()> {
    const ATTEMPTS: u32 = 40;
    let mut last_message = String::new();
    for attempt in 0..ATTEMPTS {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(error) => {
                last_message = error.to_string();
                if attempt + 1 < ATTEMPTS {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
            }
        }
    }
    Err(Error::Memory(format!(
        "Failed to move unbridgeable database '{}' to backup '{}': {last_message}",
        from.display(),
        to.display()
    )))
}

/// A lean search hit over routing decisions (the `recall_sessions` read path +
/// the gateway session-search DTO): the fields clients render into an
/// `[Auto → <brain>]` line. Mirrors the row's wire naming so callers can
/// format confidence/rationale directly; `title` is the owning session's name
/// (the `search_messages` projection's shape). Serialized as-is by the
/// session-search route.
#[derive(Debug, Clone, serde::Serialize)]
pub struct RouterDecisionSearchHit {
    pub run_id: String,
    pub session_id: String,
    pub title: Option<String>,
    pub chosen_agent: Option<String>,
    pub chosen_role: Option<String>,
    pub strategy: Option<String>,
    pub confidence: Option<f64>,
    pub rationale: Option<String>,
    pub message_excerpt: String,
    pub created_at: String,
}

/// Build a [`RouterRunRow`] from the current cursor position. Shared by the
/// get/list/active queries (all `SELECT *` or the equivalent explicit column
/// list), so a column addition is one edit.
fn router_row_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<RouterRunRow> {
    Ok(RouterRunRow {
        run_id: row.get("run_id")?,
        session_id: row.get("session_id")?,
        message_excerpt: row.get("message_excerpt")?,
        status: row.get("status")?,
        chosen_agent: row.get("chosen_agent")?,
        chosen_role: row.get("chosen_role")?,
        strategy: row.get("strategy")?,
        confidence: row.get("confidence")?,
        rationale: row.get("rationale")?,
        router_tokens: row.get("router_tokens")?,
        router_latency_ms: row.get("router_latency_ms")?,
        run_tokens: row.get("run_tokens")?,
        run_latency_ms: row.get("run_latency_ms")?,
        error: row.get("error")?,
        created_at: row.get("created_at")?,
        finished_at: row.get("finished_at")?,
    })
}

/// Raw row from the `swarm_runs` table. Timestamps are stored as TEXT (ISO 8601).
#[derive(Debug, Clone)]
pub struct SwarmRunRow {
    pub run_id: String,
    pub session_id: String,
    pub goal: String,
    pub status: String,
    pub worker_count: i64,
    pub approval_policy: String,
    /// Who owns this row's terminal transition: `launch` (the gateway's launch
    /// ceremony, via `finalize_swarm_run`) or `delegated` (a run that delegated
    /// without a launch — a chat turn's wave, a benchmark cell).
    pub origin: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub result_json: Option<String>,
    pub error: Option<String>,
}

/// One durable wave note (the drain-time persist), owned so it can cross
/// `spawn_blocking`. Plain shared types only — the swarm crate maps its board
/// notes onto this at the call site, keeping the memory crate free of a tools
/// dependency.
#[derive(Debug, Clone)]
pub struct SwarmWaveNoteInput {
    pub seq: u64,
    pub author: String,
    pub message: String,
    pub at: Timestamp,
}

/// Raw row from the `swarm_wave_notes` table (the durable wave board).
#[derive(Debug, Clone)]
pub struct SwarmWaveNoteRow {
    pub wave: i64,
    pub seq: i64,
    pub author: String,
    pub message: String,
    pub created_at: String,
}

/// One bulk-purge candidate: the run id plus the benchmark it belongs to,
/// so clients can group the destructive review by definition without a
/// second join against run rows they may not have loaded.
#[derive(Debug, Clone, Serialize)]
pub struct PurgeCandidateRow {
    pub run_id: String,
    pub benchmark_id: String,
}

/// Raw row from the `swarm_children` table.
#[derive(Debug, Clone)]
pub struct SwarmChildRow {
    pub run_id: String,
    pub child_session_id: String,
    pub wave_index: i64,
    pub child_index: i64,
    pub specialist: String,
    pub task: String,
    pub status: String,
    pub artifact_ref: Option<String>,
    pub artifact_commit: Option<String>,
    pub integration_state: String,
    /// v22: per-child live activity, persisted for reload survival.
    pub tool_timeline_json: Option<String>,
    pub pending_approval_json: Option<String>,
    /// v60: the child's final OxLoop iteration count (stamped from the
    /// terminal progress event). `None` = no terminal event was seen; the
    /// parallelism metric excludes such children.
    pub steps: Option<i64>,
}

/// Provider catalog rows read together for compatibility validation.
pub struct ProviderCatalogRows {
    pub connections: Vec<ProviderConnectionRow>,
    pub profiles: Vec<ProviderProfileRow>,
    pub prompts: Vec<PromptAssetRow>,
}

/// Raw row from `provider_connections` (schema v28). A connection owns one
/// endpoint + one API key reference (the key value itself lives in the 0600
/// secrets.json file store, never in SQLite). The runtime maps this to
/// `llm_providers::ConnectionConfig` during hydration.
#[derive(Debug, Clone)]
pub struct ProviderConnectionRow {
    pub id: String,
    pub display_name: Option<String>,
    pub base_url: String,
    pub api_key_ref: Option<String>,
    pub provider_type: Option<String>,
    pub api_mode: String,
    pub auth_mode: String,
    pub timeout_seconds: i64,
    pub max_retries: i64,
    pub request_options_json: String,
    pub headers_json: String,
    pub reasoning_effort: Option<String>,
    pub thinking_style: Option<String>,
    pub secret_configured: i64,
}

/// Raw row from `provider_profiles` (schema v29). One row per model profile.
/// `connection_id` optionally references a `provider_connections` row; when set,
/// the connection supplies the endpoint + key + transport and the profile layers
/// on model + behavior. The runtime maps this to `llm_providers::AgentConfig`.
#[derive(Debug, Clone)]
pub struct ProviderProfileRow {
    pub id: String,
    pub display_name: String,
    /// 1 when `display_name` is the operator's own; 0 means the runtime labels
    /// the profile from its model + role (`llm_providers::derived_agent_name`).
    pub display_name_custom: i64,
    pub connection_id: Option<String>,
    pub base_url: String,
    pub api_key_ref: Option<String>,
    pub model: String,
    pub temperature: f64,
    pub timeout_seconds: i64,
    pub max_retries: i64,
    pub provider_type: Option<String>,
    pub api_mode: String,
    /// How the profile authenticates: `api_key` (the default) or
    /// `chatgpt_subscription` (the ChatGPT-plan Responses route, credentialed
    /// by the sign-in store).
    pub auth_mode: String,
    pub experimental_text_tool_protocol: i64,
    pub recover_leaked_tool_calls: i64,
    pub vision: i64,
    pub fallback_providers_json: String,
    pub request_options_json: String,
    pub headers_json: String,
    pub reasoning_effort: Option<String>,
    pub thinking_style: Option<String>,
    pub secret_configured: i64,
    pub max_iterations: i64,
    pub max_history_window: i64,
    pub max_tool_output_chars: i64,
    pub compact_mode: i64,
    pub tool_use_policy: String,
    pub inline_images: i64,
    pub system_prompt_ids_json: String,
    pub role: String,
    pub ordinal: i64,
    /// 1 when the profile is archived: not offered by the picker or automatic
    /// selection, but still a live row so recorded runs and artifacts resolve.
    pub archived: i64,
    pub context_window_tokens: Option<i64>,
    /// Per-profile streaming runaway-output budget (chars); NULL = the
    /// built-in 1,000,000-char guard.
    pub stream_output_char_cap: Option<i64>,
    /// Per-profile stream-stall budget (seconds); NULL = the built-in 600 s
    /// watch.
    pub stream_stall_seconds: Option<i64>,
    pub turn_text_char_cap: Option<i64>,
}

/// Raw row from `swarm_presets` (schema v59): one saved Crew. The payload
/// is the validated `shared::swarm::SwarmPresetPayload` JSON; the runtime
/// service owns typing + validation.
#[derive(Debug, Clone)]
pub struct SwarmPresetRow {
    pub id: String,
    pub name: String,
    pub payload_json: String,
    pub created_at: String,
    pub updated_at: String,
}

/// A repository-owned or user-created prompt asset. `kind = "system"` is
/// selectable as a provider profile instruction; `kind = "runtime"` is an
/// internal template imported for inspection and live prompt tuning.
#[derive(Debug, Clone)]
pub struct PromptAssetRow {
    pub id: String,
    pub kind: String,
    pub display_name: String,
    pub description: String,
    pub body: String,
    pub source_path: Option<String>,
    pub built_in: i64,
    pub created_at: String,
    pub updated_at: String,
}

/// A persisted configurable OxLoop recovery profile.
#[derive(Debug, Clone)]
pub struct RecoveryProfileRow {
    pub id: String,
    pub display_name: String,
    pub description: String,
    pub routes_json: String,
    pub source_path: Option<String>,
    pub built_in: i64,
    pub created_at: String,
    pub updated_at: String,
}

fn recovery_profile_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RecoveryProfileRow> {
    Ok(RecoveryProfileRow {
        id: row.get("id")?,
        display_name: row.get("display_name")?,
        description: row.get("description")?,
        routes_json: row.get("routes_json")?,
        source_path: row.get("source_path")?,
        built_in: row.get("built_in")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

fn prompt_asset_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PromptAssetRow> {
    Ok(PromptAssetRow {
        id: row.get("id")?,
        kind: row.get("kind")?,
        display_name: row.get("display_name")?,
        description: row.get("description")?,
        body: row.get("body")?,
        source_path: row.get("source_path")?,
        built_in: row.get("built_in")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

/// Raw row from the `router_runs` table (schema v23). Timestamps stored as
/// TEXT (ISO 8601). The decision columns (`chosen_*`, `strategy`, `confidence`,
/// `rationale`, `router_tokens`, `router_latency_ms`) are nullable only on the
/// brief launch→classify window; once the engine returns they are stamped and
/// never change.
#[derive(Debug, Clone)]
pub struct RouterRunRow {
    pub run_id: String,
    pub session_id: String,
    pub message_excerpt: String,
    pub status: String,
    pub chosen_agent: Option<String>,
    pub chosen_role: Option<String>,
    pub strategy: Option<String>,
    pub confidence: Option<f64>,
    pub rationale: Option<String>,
    pub router_tokens: Option<i64>,
    pub router_latency_ms: Option<i64>,
    pub run_tokens: Option<i64>,
    pub run_latency_ms: Option<i64>,
    pub error: Option<String>,
    pub created_at: String,
    pub finished_at: Option<String>,
}

/// Build a [`SessionMessageSummary`] from the shared column tuple used by both
/// the single-session and batched summary queries:
/// `(message_count, first_user_content, first_user_timestamp,
/// Shared column tuple returned by both the single-session and batched
/// summary queries:
/// `(message_count, first_user_content, first_user_timestamp,
///   last_visible_content, last_visible_timestamp, last_visible_attachments)`.
type SummaryColumns = (
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// Shared row mapper for the session-summary projection, used by
/// `session_message_summaries_all` and by the summary block of
/// `session_list_snapshot`. Column order is the canonical
/// `session_message_summary_for` SELECT (session_id first, then the summary
/// columns), so the summary construction stays shared via
/// `build_session_message_summary`.
fn session_summary_row_mapper(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<(String, SummaryColumns)> {
    Ok((
        row.get(0)?,
        (
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
            row.get(5)?,
            row.get(6)?,
        ),
    ))
}

/// Build a [`SessionMessageSummary`] from the shared [`SummaryColumns`] tuple
/// used by both the single-session and batched summary queries.
fn build_session_message_summary(
    (
        message_count,
        first_user_content,
        first_user_timestamp,
        last_visible_content,
        last_visible_timestamp,
        last_visible_attachments,
    ): SummaryColumns,
) -> Result<SessionMessageSummary> {
    let first_user_message = match (first_user_content, first_user_timestamp) {
        (Some(content), Some(ts)) => Some(MessageSummaryMessage {
            content,
            timestamp: parse_timestamp(&ts).map_err(sqlite_err)?,
            // `first_user` deliberately reports 0 attachments: the original
            // 3-query path hardcoded attachment_count = 0 for it (the first
            // user message rarely carries attachments, and list views only
            // use this column for the title fallback).
            attachment_count: 0,
        }),
        _ => None,
    };
    let last_visible = match (last_visible_content, last_visible_timestamp) {
        (Some(content), Some(ts)) => {
            let attachment_count = last_visible_attachments
                .as_deref()
                .and_then(|json| parse_json_vec::<MessageAttachment>(json).ok())
                .map(|attachments| attachments.len())
                .unwrap_or(0);
            Some(MessageSummaryMessage {
                content,
                timestamp: parse_timestamp(&ts).map_err(sqlite_err)?,
                attachment_count,
            })
        }
        _ => None,
    };
    let last_timestamp = last_visible.as_ref().map(|m| m.timestamp);
    Ok(SessionMessageSummary {
        message_count: message_count as usize,
        first_user_message,
        last_visible,
        last_timestamp,
    })
}

/// Apply per-connection PRAGMAs every time the pool hands out a connection.
/// `journal_mode = WAL` persists in the database header (and is process-global),
/// so it is set here too on first connection creation and becomes a no-op
/// afterwards; the remaining pragmas are connection-scoped and must be re-applied.
#[derive(Debug)]
struct SqliteConnectionCustomizer;

impl r2d2::CustomizeConnection<Connection, rusqlite::Error> for SqliteConnectionCustomizer {
    fn on_acquire(&self, conn: &mut Connection) -> std::result::Result<(), rusqlite::Error> {
        // The per-checkout subset only. `journal_mode = WAL` is persistent (set
        // by the warm-up open in `new()`) and `busy_timeout` must stay first —
        // see `checkout_connection_pragmas`.
        conn.execute_batch(&sql("checkout_connection_pragmas", &[]))
    }
}

mod agent;
mod benchmark;
mod canvas;
mod catalog;
mod devices;
mod flight;
mod message;
mod migrations;
mod parse;
mod prompt_drafts;
mod providers;
mod push_subscriptions;
mod queries;
mod read;
mod retention;
mod router;
mod session;
mod session_goals;
mod session_state;
mod skills;
mod swarm;
mod swarm_presets;
mod usage;
mod write;

pub(crate) use flight::*;
pub use migrations::SQLITE_SCHEMA_VERSION;
pub(crate) use migrations::*;
pub(crate) use parse::*;
pub(crate) use queries::*;
pub(crate) use read::*;
pub use retention::DatabaseStats;
pub(crate) use write::*;

fn sqlite_err(error: rusqlite::Error) -> Error {
    Error::Memory(format!("sqlite error: {error}"))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod feedback_tests;

#[cfg(test)]
mod canvas_tests;

#[cfg(test)]
mod prompt_drafts_tests;
