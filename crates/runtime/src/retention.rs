//! Age-based retention sweeps — the operator-controllable answer to database
//! growth (`[memory.retention]`).
//!
//! Tracking is never optional: the audit layer (run events, run steps, flight
//! receipts) is load-bearing for startup recovery, receipts, and analytics.
//! What the sweep owns is how long that layer lives. Scopes, defaulting, and
//! hard guarantees:
//!
//! - **Run diagnostics** (`run_diagnostics_days`, default 30): `agent_run_events`,
//!   `agent_run_steps`, and flight receipts (+ child tables) older than the
//!   cutoff. The transcript (`messages`) is never touched by this scope.
//! - **Terminal benchmark runs** (`benchmark_runs_days`, default 0 = keep
//!   forever): the same audited cascade as `oxagent benchmark purge
//!   --older-than-days` — definition snapshots, task runs, scorecards, and
//!   the hidden cell sessions. `queued`/`running` runs are never selected.
//!   Scorecards are cheap in bytes and expensive to reproduce, so the scope
//!   ships disabled; operators opt in.
//! - **Archived sessions** (`archived_session_days`, default 0 = keep
//!   forever): full delete (transcript included) of archived sessions
//!   untouched past the cutoff, spool + canvas lifecycle included. Sessions
//!   with a still-running agent run are skipped, never deleted underneath a
//!   live run.
//! - **Backup files** (`backup_files_days`, default 90): backup copies of
//!   the live database beside it (both shipped namings and ad-hoc
//!   `memory.db.<suffix>` rescue copies) past the cutoff — the newest
//!   backup is always kept, the live file and its sidecars never match.
//!
//! Sweeps run at gateway startup and then on the configured interval
//! (`sweep_interval_hours`, default 24), reading the live config each pass so
//! a Settings PATCH re-scopes the next sweep without a restart. The operator
//! surfaces (`POST /api/v1/memory/purge`, `oxagent memory purge`) run the same
//! sweep on demand, optionally with an explicit day override and a `VACUUM`
//! to hand the freed pages back to the filesystem.

use std::path::PathBuf;

use chrono::Utc;

use crate::OxAgentRuntime;

/// One completed sweep, rendered to the operator surfaces.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct RetentionReport {
    pub run_events_deleted: usize,
    pub run_steps_deleted: usize,
    pub flight_receipts_deleted: usize,
    pub goal_events_deleted: usize,
    pub benchmark_runs_purged: usize,
    pub archived_sessions_deleted: usize,
    pub backup_files_deleted: usize,
    /// Non-fatal per-scope failures — a sweep is best-effort by design; a
    /// scope that errors is reported, never propagated.
    pub errors: Vec<String>,
    pub duration_ms: u64,
    pub vacuumed: bool,
    /// `PRAGMA optimize` ran as part of the sweep (see `optimize_ran` vs
    /// `vacuumed`: optimize is unconditional and cheap; vacuum stays
    /// operator-opted).
    pub optimize_ran: bool,
    pub db_bytes_before: Option<u64>,
    pub db_bytes_after: Option<u64>,
    pub freelist_pages_after: Option<u64>,
    pub finished_at: String,
}

impl RetentionReport {
    pub fn total_deleted(&self) -> usize {
        self.run_events_deleted
            + self.run_steps_deleted
            + self.flight_receipts_deleted
            + self.goal_events_deleted
            + self.benchmark_runs_purged
            + self.archived_sessions_deleted
            + self.backup_files_deleted
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or_else(|_| serde_json::json!({}))
    }
}

/// Sweep invocation options. The day scopes come from the live
/// `[memory.retention]` config unless `days_override` is set (the explicit
/// `--older-than-days` / "purge now" path, applied to every enabled scope).
#[derive(Debug, Clone, Copy, Default)]
pub struct SweepOptions {
    pub days_override: Option<u32>,
    /// Reclaim freed pages after the deletions (`VACUUM` + WAL checkpoint).
    /// Off for the timed sweeps — an idle gateway frees pages to the freelist
    /// and the next explicit purge or CLI run vacuums them; automatic full-file
    /// rewrites are a deliberate operator act.
    pub vacuum: bool,
}

impl OxAgentRuntime {
    /// Live database size profile for the operator surfaces (the
    /// memory-settings route renders it; transport adapters read it through
    /// this facade, not the store).
    pub async fn database_stats(
        &self,
    ) -> shared::error::Result<Option<memory::sqlite::DatabaseStats>> {
        self.store().database_stats().await
    }

    /// Run one retention sweep. Every scope is independent and best-effort: a
    /// scope that fails records its error in the report and the remaining
    /// scopes still run.
    pub async fn run_retention_sweep(
        &self,
        options: SweepOptions,
    ) -> shared::error::Result<RetentionReport> {
        let started = std::time::Instant::now();
        let mut report = RetentionReport::default();
        let retention = self.generation().config.memory.retention.clone();
        let days = |configured: u32| options.days_override.unwrap_or(configured);
        let cutoff = |d: u32| (Utc::now() - chrono::Duration::days(d as i64)).to_rfc3339();
        let store = self.store();

        report.db_bytes_before = store
            .database_stats()
            .await
            .ok()
            .flatten()
            .map(|s| s.db_bytes);

        // Run diagnostics: events, steps, receipts. Zero days = keep forever.
        let diagnostics_days = days(retention.run_diagnostics_days);
        if diagnostics_days > 0 {
            let cutoff = cutoff(diagnostics_days);
            report.run_events_deleted = store
                .delete_run_events_before(cutoff.clone())
                .await
                .unwrap_or_else(|error| {
                    report.errors.push(format!("run events: {error}"));
                    0
                });
            report.run_steps_deleted = store
                .delete_run_steps_before(cutoff.clone())
                .await
                .unwrap_or_else(|error| {
                    report.errors.push(format!("run steps: {error}"));
                    0
                });
            report.flight_receipts_deleted = store
                .delete_flight_receipts_before(cutoff.clone())
                .await
                .unwrap_or_else(|error| {
                    report.errors.push(format!("flight receipts: {error}"));
                    0
                });
        }

        // Session-goal change-log rows: pure audit telemetry. Zero days =
        // keep forever. The goal rows and verifier verdicts live and die
        // with their sessions, never this sweep.
        let goal_event_days = days(retention.goal_events_days);
        if goal_event_days > 0 {
            report.goal_events_deleted = store
                .delete_goal_events_before(&cutoff(goal_event_days))
                .await
                .unwrap_or_else(|error| {
                    report.errors.push(format!("goal events: {error}"));
                    0
                });
        }

        // Terminal benchmark runs through the audited purge cascade.
        let benchmark_days = days(retention.benchmark_runs_days);
        if benchmark_days > 0 {
            let cutoff = cutoff(benchmark_days);
            match store.terminal_benchmark_runs_before(&cutoff).await {
                Ok(candidates) => {
                    for candidate in &candidates {
                        match store.delete_benchmark_run(&candidate.run_id).await {
                            Ok(()) => report.benchmark_runs_purged += 1,
                            Err(error) => {
                                report
                                    .errors
                                    .push(format!("benchmark run {}: {error}", candidate.run_id));
                                break;
                            }
                        }
                    }
                }
                Err(error) => report.errors.push(format!("benchmark purge: {error}")),
            }
        }

        // Archived sessions — explicit opt-in (default keep-forever), full
        // lifecycle delete, skipping anything with a live run.
        let archived_days = days(retention.archived_session_days);
        if archived_days > 0 {
            let cutoff = cutoff(archived_days);
            const ARCHIVED_SWEEP_BATCH: usize = 200;
            match store
                .archived_session_ids_before(cutoff, ARCHIVED_SWEEP_BATCH)
                .await
            {
                Ok(sessions) => {
                    for session in &sessions {
                        match self.delete_archived_session(session).await {
                            Ok(true) => report.archived_sessions_deleted += 1,
                            Ok(false) => {}
                            Err(error) => {
                                report
                                    .errors
                                    .push(format!("archived session {session}: {error}"));
                            }
                        }
                    }
                }
                Err(error) => report.errors.push(format!("archived sessions: {error}")),
            }
        }

        // Stale rebuild backups beside the live database; the newest always
        // survives regardless of age.
        let backup_days = days(retention.backup_files_days);
        if backup_days > 0 {
            if let Some(path) = store.path() {
                if let Some(dir) = path.parent() {
                    let cutoff = std::time::SystemTime::now()
                        - std::time::Duration::from_secs(backup_days as u64 * 24 * 3600);
                    let stem = path
                        .file_stem()
                        .map(|stem| stem.to_string_lossy().to_string())
                        .unwrap_or_else(|| "memory".to_string());
                    report.backup_files_deleted = prune_backup_files(dir, &stem, cutoff);
                }
            }
        }

        if options.vacuum {
            match store.vacuum().await {
                Ok(()) => report.vacuumed = true,
                Err(error) => report.errors.push(format!("vacuum: {error}")),
            }
        }

        // `PRAGMA optimize` rides the sweep cadence: the connection pool is
        // process-long, so the boot-time call in `initialize()` was otherwise
        // the only one a gateway ever ran. Cheap, idempotent, and best-effort
        // like every scope here.
        match store.optimize().await {
            Ok(()) => report.optimize_ran = true,
            Err(error) => report.errors.push(format!("optimize: {error}")),
        }

        if let Some(stats) = store.database_stats().await.ok().flatten() {
            report.db_bytes_after = Some(stats.db_bytes);
            report.freelist_pages_after = Some(stats.freelist_pages);
        }
        report.duration_ms = started.elapsed().as_millis() as u64;
        report.finished_at = Utc::now().to_rfc3339();
        Ok(report)
    }

    /// Full-lifecycle delete of one archived session: spool and canvas
    /// artifacts first (their locating metadata dies with the row), then the
    /// row itself. `Ok(false)` means the session was skipped — it grew a live
    /// agent run between listing and deletion.
    async fn delete_archived_session(
        &self,
        session_id: &shared::types::SessionId,
    ) -> shared::error::Result<bool> {
        let runs = self.store().list_agent_runs(session_id, 1, false).await?;
        if runs.first().is_some_and(|run| run.status == "running") {
            return Ok(false);
        }
        super::spool::remove_session_spool(self, session_id).await;
        super::canvas::remove_session_canvas(self, session_id).await;
        self.store().delete_session(session_id).await?;
        Ok(true)
    }
}

/// Delete stale backup copies of the live database in `dir`: the shipped
/// rebuild namings (`memory.bak.v<n>` — with_extension on "memory.db" — and
/// the colloquial `memory.db.bak.*`) **plus any other copy that carries the
/// full live name as a dot-prefix** (`memory.db.pre-rescue.20260626` and
/// friends) whose mtime predates `cutoff`, always keeping the newest one.
/// The live file and its SQLite sidecars (`memory.db-wal/-shm/-journal`)
/// never match: every prefix requires the dot after the full name, and the
/// sidecars join on a dash. Best-effort: unreadable entries are skipped,
/// removal failures counted as kept.
fn prune_backup_files(dir: &std::path::Path, stem: &str, cutoff: std::time::SystemTime) -> usize {
    let live_name = format!("{stem}.db");
    let prefixes = [format!("{stem}.bak."), format!("{live_name}.")];
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            tracing::warn!(?error, dir = %dir.display(), "retention: cannot list database dir for backup pruning");
            return 0;
        }
    };
    let mut backups: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            prefixes
                .iter()
                .any(|prefix| name.starts_with(prefix.as_str()))
        })
        .filter_map(|entry| {
            let mtime = entry.metadata().and_then(|meta| meta.modified()).ok()?;
            Some((mtime, entry.path()))
        })
        .collect();
    backups.sort_by_key(|(mtime, _)| std::cmp::Reverse(*mtime)); // newest first
    let mut deleted = 0;
    for (index, (mtime, path)) in backups.iter().enumerate() {
        // The newest backup survives unconditionally — it is the only
        // rebuild fallback if the live file is corrupt.
        if index == 0 || *mtime >= cutoff {
            continue;
        }
        match std::fs::remove_file(path) {
            Ok(()) => deleted += 1,
            Err(error) => {
                tracing::warn!(?error, path = %path.display(), "retention: failed to remove stale backup");
            }
        }
    }
    deleted
}

/// Spawned alongside the other workers: one sweep at startup, then on the
/// configured interval. The retention config is re-read from the live
/// generation each pass, so a Settings PATCH re-scopes without a restart.
pub(crate) async fn run_retention_worker(
    runtime: OxAgentRuntime,
    cancellation: tokio_util::sync::CancellationToken,
) {
    loop {
        let interval_hours = runtime
            .generation()
            .config
            .memory
            .retention
            .sweep_interval_hours;
        let options = SweepOptions::default();
        match runtime.run_retention_sweep(options).await {
            Ok(report) => {
                runtime.record_last_sweep(report.clone()).await;
                if report.total_deleted() > 0 || !report.errors.is_empty() {
                    tracing::info!(
                        events = report.run_events_deleted,
                        steps = report.run_steps_deleted,
                        receipts = report.flight_receipts_deleted,
                        benchmark_runs = report.benchmark_runs_purged,
                        archived_sessions = report.archived_sessions_deleted,
                        backups = report.backup_files_deleted,
                        errors = report.errors.len(),
                        duration_ms = report.duration_ms,
                        "retention sweep complete"
                    );
                }
            }
            Err(error) => {
                tracing::warn!(%error, "retention sweep failed");
            }
        }
        if interval_hours == 0 {
            tracing::info!("retention: sweep_interval_hours = 0 — startup sweeps only");
            cancellation.cancelled().await;
            return;
        }
        tokio::select! {
            _ = cancellation.cancelled() => return,
            _ = tokio::time::sleep(std::time::Duration::from_secs(
                interval_hours as u64 * 3600,
            )) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use config::Config;
    use std::sync::Arc;

    async fn runtime_in(dir: &tempfile::TempDir) -> OxAgentRuntime {
        let mut config = Config::default();
        config.agent.workspace = dir.path().to_path_buf();
        let store = Arc::new(memory::Store::from(
            memory::Memory::load_persistent(dir.path().join("memory.db"))
                .await
                .unwrap(),
        ));
        crate::RuntimeBuilder::from_config_and_store(config, Arc::clone(&store))
            .build()
            .await
            .unwrap()
    }

    fn run_record(
        run_id: &str,
        session_id: &str,
        started_at: chrono::DateTime<chrono::Utc>,
    ) -> memory::AgentRunRecord {
        memory::AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: run_id.to_string(),
            session_id: session_id.to_string(),
            channel: "chat".to_string(),
            user_id: None,
            model: "m".to_string(),
            thread_id: "t".to_string(),
            route_mode: None,
            requested_agent: None,
            selected_agent: None,
            status: "completed".to_string(),
            started_at,
            finished_at: Some(started_at + chrono::Duration::minutes(1)),
            final_response: Some("done".to_string()),
            final_reasoning: None,
            error: None,
            total_tool_calls: 0,
            steps: vec![memory::AgentRunStepRecord {
                iteration: 1,
                llm_content: "step".to_string(),
                llm_reasoning: None,
                finish_reason: None,
                tool_calls: Vec::new(),
                tool_results: Vec::new(),
                started_at,
                finished_at: None,
                prompt_tokens: 0,
                completion_tokens: 0,
                total_tokens: 0,
                reasoning_tokens: None,
                reasoning_tokens_estimate: None,
                usage_source: "unknown".to_string(),
                provider_attempts: None,
                stream_open_ms: None,
                first_token_ms: None,
                stream_decode_ms: None,
                reasoning_decode_ms: None,
                content_decode_ms: None,
            }],
            events: Vec::new(),
            command_approvals: Vec::new(),
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            reported_reasoning_tokens: 0,
            reasoning_tokens_complete: true,
            estimated_reasoning_tokens: 0,
            usage_source: "unknown".to_string(),
            provider_attempts: None,
            provider_retry_count: None,
            provider_attempts_complete: true,
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 0,

            prompt_section_sizes: Vec::new(),
            tool_surface_bytes: None,
        }
    }

    async fn seed_retention_session(
        runtime: &OxAgentRuntime,
        id: &str,
        flag: Option<serde_json::Value>,
    ) {
        let mut metadata = shared::types::SessionMetadata::new();
        let workspace = &runtime.generation().config.agent.workspace;
        shared::types::apply_project_root(&mut metadata, Some(workspace.to_str().unwrap()));
        if let Some(value) = flag {
            metadata
                .metadata
                .insert(shared::types::SESSION_ARCHIVED_KEY.into(), value);
        }
        runtime
            .sessions()
            .create_with_metadata(id.to_owned(), metadata)
            .await
            .unwrap();
        let mut message = shared::types::Message::user("keep this transcript");
        if id != "recent" {
            message.timestamp -= chrono::Duration::days(100);
        }
        runtime
            .store()
            .append_message(&id.to_owned(), message)
            .await;
    }

    #[tokio::test]
    async fn archived_retention_only_deletes_old_inactive_archives() {
        use serde_json::json;
        let dir = tempfile::tempdir().unwrap();
        let runtime = runtime_in(&dir).await;
        let cases = [
            ("absent", None),
            ("null", Some(json!(null))),
            ("false", Some(json!(false))),
            ("zero", Some(json!(0))),
            ("empty", Some(json!(""))),
            ("true", Some(json!(true))),
            ("one", Some(json!(1))),
            ("recent", Some(json!(true))),
            ("running", Some(json!(true))),
        ];
        let roots = [
            dir.path().join(".oxagent/spool"),
            dir.path().join(shared::canvas::CANVAS_DIR_NAME),
        ];
        for (id, flag) in &cases {
            seed_retention_session(&runtime, id, flag.clone()).await;
            for root in &roots {
                std::fs::create_dir_all(root.join(id)).unwrap();
                std::fs::write(root.join(id).join("artifact"), b"saved").unwrap();
            }
        }
        let mut run = run_record("live", "running", Utc::now() - chrono::Duration::days(100));
        run.status = "running".into();
        run.finished_at = None;
        runtime.store().record_agent_run(run).await.unwrap();
        let report = runtime
            .run_retention_sweep(SweepOptions {
                days_override: Some(30),
                vacuum: false,
            })
            .await
            .unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(report.archived_sessions_deleted, 2);
        for (id, _) in cases {
            let keep = !matches!(id, "true" | "one");
            assert_eq!(
                runtime.sessions().exists(&id.to_owned()).await,
                keep,
                "{id}"
            );
            for root in &roots {
                assert_eq!(
                    root.join(id).join("artifact").exists(),
                    keep,
                    "{id}: {root:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn retention_sweep_ages_out_old_diagnostics_and_backups_and_keeps_the_newest_backup() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = runtime_in(&dir).await;
        let old = chrono::Utc::now() - chrono::Duration::days(100);
        let fresh = chrono::Utc::now();

        for (session, ts) in [("s-old", old), ("s-new", fresh)] {
            runtime
                .sessions()
                .create_with_metadata(session.to_string(), shared::types::SessionMetadata::new())
                .await
                .unwrap();
            // Message appends restamp `updated_at` to the message's timestamp,
            // which is how the old session is backdated past every cutoff.
            runtime
                .store()
                .append_message(
                    &session.to_string(),
                    shared::types::Message {
                        id: None,
                        role: shared::types::MessageRole::User,
                        content: "hello".to_string(),
                        timestamp: ts,
                        tool_calls: None,
                        tool_results: None,
                        attachments: Vec::new(),
                        tool_call_id: None,
                        reasoning_content: None,
                        reasoning_ms: None,
                        model: None,
                        held: false,
                        origin: None,
                    },
                )
                .await;
            runtime
                .store()
                .record_agent_run(run_record(&format!("run-{session}"), session, ts))
                .await
                .unwrap();
            // Run events persist through their own path (push_oxloop_event),
            // not the run record.
            runtime
                .store()
                .record_agent_run_event(memory::AgentRunEventRecord {
                    event_id: format!("evt-{session}"),
                    run_id: format!("run-{session}"),
                    session_id: session.to_string(),
                    name: "oxloop.test".to_string(),
                    iteration: None,
                    message: "m".to_string(),
                    payload: serde_json::json!({}),
                    created_at: ts,
                })
                .await
                .unwrap();
        }

        // Two rebuild backups: one ancient, one fresh. The newest survives.
        let backup_old = dir.path().join("memory.bak.v55");
        std::fs::write(&backup_old, b"old backup").unwrap();
        let file = std::fs::File::options()
            .write(true)
            .open(&backup_old)
            .unwrap();
        file.set_times(std::fs::FileTimes::new().set_modified(
            std::time::SystemTime::now() - std::time::Duration::from_secs(200 * 24 * 3600),
        ))
        .unwrap();
        drop(file);
        let backup_fresh = dir.path().join("memory.db.bak.v56");
        std::fs::write(&backup_fresh, b"fresh backup").unwrap();

        let report = runtime
            .run_retention_sweep(SweepOptions {
                days_override: None,
                vacuum: false,
            })
            .await
            .unwrap();

        assert_eq!(report.run_events_deleted, 1, "only the old run's event");
        assert_eq!(report.run_steps_deleted, 1, "only the old run's step");
        assert_eq!(report.benchmark_runs_purged, 0, "no benchmark runs exist");
        assert_eq!(
            report.archived_sessions_deleted, 0,
            "scope defaults to keep-forever"
        );
        assert_eq!(report.backup_files_deleted, 1, "stale backup removed");
        assert!(!backup_old.exists(), "the aged-out backup is gone");
        assert!(backup_fresh.exists(), "the newest backup always survives");
        assert!(
            report.optimize_ran,
            "the sweep refreshes planner statistics on every tick"
        );
        assert!(
            report.errors.is_empty(),
            "no scope errors: {:?}",
            report.errors
        );

        // The old run's summary row survives the telemetry sweep — run lists
        // and analytics still read it.
        let old_run = runtime
            .store()
            .get_agent_run("run-s-old")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(old_run.status, "completed");
        assert!(
            old_run.steps.is_empty(),
            "the old run's steps were aged out"
        );

        // The fresh run keeps everything, including its telemetry.
        let new_run = runtime
            .store()
            .get_agent_run("run-s-new")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(new_run.steps.len(), 1);
        assert_eq!(new_run.events.len(), 1);

        let last = runtime.last_retention_sweep().await;
        assert!(
            last.is_none(),
            "the worker, not run_retention_sweep, records the report"
        );
    }
}

#[cfg(test)]
mod backup_sweep_tests {
    use super::prune_backup_files;
    use std::time::{Duration, SystemTime};

    // The prune keeps files NEWER than the cutoff, so the fixture's cutoff
    // sits between the "old" (120 days) and "recent" (1 hour) ages.
    fn cutoff() -> SystemTime {
        SystemTime::now() - Duration::from_secs(100 * 24 * 3600)
    }

    fn touch(dir: &std::path::Path, name: &str, age: Duration) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, b"x").unwrap();
        let mtime = SystemTime::now() - age;
        filetime::set_file_mtime(&path, filetime::FileTime::from_system_time(mtime)).unwrap();
        path
    }

    fn live_db(dir: &std::path::Path) -> std::path::PathBuf {
        let path = dir.join("memory.db");
        std::fs::write(&path, b"live").unwrap();
        path
    }

    #[test]
    fn operator_rescue_copies_age_out_like_shipped_backups() {
        let dir = tempfile::tempdir().unwrap();
        let _live = live_db(dir.path());
        let old = Duration::from_secs(120 * 24 * 3600);
        let rescued = touch(dir.path(), "memory.db.pre-rescue.20260626", old);
        let shipped = touch(dir.path(), "memory.bak.v3", old);
        let recent = touch(
            dir.path(),
            "memory.db.bak.recent",
            Duration::from_secs(3600),
        );

        let deleted = prune_backup_files(dir.path(), "memory", cutoff());
        // Newest survives unconditionally; everything else is past the
        // (epoch) cutoff. The ad-hoc rescue copy must sweep like a shipped
        // backup — that is the bug: only the shipped namings matched.
        assert_eq!(deleted, 2, "rescue copy + old shipped backup must go");
        assert!(
            !rescued.exists(),
            "ad-hoc rescue copy must not strand forever"
        );
        assert!(!shipped.exists());
        assert!(recent.exists(), "the newest backup always survives");
        assert!(
            live_db(dir.path()).exists(),
            "the live database is never touched"
        );
    }

    #[test]
    fn live_database_and_sqlite_sidecars_never_match_the_copy_prefixes() {
        let dir = tempfile::tempdir().unwrap();
        let _live = live_db(dir.path());
        let wal = touch(dir.path(), "memory.db-wal", Duration::from_secs(0));
        let shm = touch(dir.path(), "memory.db-shm", Duration::from_secs(0));
        let recent = Duration::from_secs(3600);
        let backup = touch(dir.path(), "memory.db.bak.old", recent);

        let deleted = prune_backup_files(dir.path(), "memory", cutoff());
        assert_eq!(deleted, 0, "recent backups stay; nothing else matches");
        assert!(
            wal.exists() && shm.exists(),
            "SQLite sidecars are not backups"
        );
        assert!(backup.exists());
    }
}
