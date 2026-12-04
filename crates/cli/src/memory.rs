//! `oxagent memory` — the operator's database retention surface.
//!
//! The transcript is never the problem by itself; the audit layer (run
//! events, run steps, flight receipts) and terminal benchmark runs are what
//! grow without bound in a heavily used database. These commands make the
//! retention contract inspectable (`stats`) and executable (`purge`) — the
//! same sweep the gateway runs on its `[memory.retention]` schedule, with an
//! explicit `VACUUM` so the freed pages actually return to the filesystem.

use std::path::PathBuf;
use std::sync::Arc;

use clap::Subcommand;

use crate::cli_util::{confirm_destructive, load_memory};

#[derive(Debug, Subcommand)]
pub enum MemoryAction {
    /// Show the live database size profile and the configured retention
    /// scopes (read-only; runs against the local database directly)
    Stats {
        /// Print raw JSON
        #[arg(long)]
        json: bool,
    },
    /// Run the age-based retention sweep now (the gateway's scheduled sweep,
    /// on demand). Transcripts are never deleted: the sweep trims run
    /// diagnostics, terminal benchmark runs, stale rebuild backups — and
    /// archived sessions only when `archived_session_days` is set.
    Purge {
        /// Apply this many-days cutoff to every enabled scope instead of the
        /// configured `[memory.retention]` values
        #[arg(long)]
        older_than_days: Option<u64>,

        /// Skip the final `VACUUM` (deletions free pages to the freelist but
        /// the database file keeps its size until vacuumed)
        #[arg(long)]
        no_vacuum: bool,

        /// Confirm the deletion without prompting
        #[arg(long)]
        yes: bool,

        /// Print raw JSON
        #[arg(long)]
        json: bool,
    },
}

pub(crate) async fn command_memory(
    config_path: Option<PathBuf>,
    action: MemoryAction,
) -> anyhow::Result<()> {
    let config_manager = config::ConfigManager::new(config_path).await?;
    let config = config_manager.get().await.clone();
    match action {
        MemoryAction::Stats { json } => {
            let memory = load_memory(&config).await?;
            let retention = &config.memory.retention;
            let now = chrono::Utc::now();
            let cutoff = |days: u32| {
                (now - chrono::Duration::days(days as i64))
                    .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
            };
            let stats = memory.database_stats().await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "database": stats,
                        "retention": {
                            "run_diagnostics_days": retention.run_diagnostics_days,
                            "benchmark_runs_days": retention.benchmark_runs_days,
                            "archived_session_days": retention.archived_session_days,
                            "backup_files_days": retention.backup_files_days,
                            "sweep_interval_hours": retention.sweep_interval_hours,
                        },
                        "cutoffs": {
                            "run_diagnostics": scope_cutoff(retention.run_diagnostics_days, &cutoff),
                            "benchmark_runs": scope_cutoff(retention.benchmark_runs_days, &cutoff),
                            "archived_sessions": scope_cutoff(retention.archived_session_days, &cutoff),
                            "backup_files": scope_cutoff(retention.backup_files_days, &cutoff),
                        },
                    }))?
                );
                return Ok(());
            }
            if let Some(stats) = stats {
                println!(
                    "database: {} (+ {} WAL)",
                    human_bytes(stats.db_bytes),
                    human_bytes(stats.wal_bytes)
                );
                println!(
                    "pages: {} total, {} free ({:.1}% reclaimable by VACUUM)",
                    stats.page_count,
                    stats.freelist_pages,
                    if stats.page_count > 0 {
                        stats.freelist_pages as f64 * 100.0 / stats.page_count as f64
                    } else {
                        0.0
                    }
                );
            } else {
                println!("database: not SQLite-backed (no stats)");
            }
            println!(
                "retention: run diagnostics {}d · benchmark runs {}d · archived sessions {}d · backups {}d · sweep every {}h (0 = keep forever)",
                retention.run_diagnostics_days,
                retention.benchmark_runs_days,
                retention.archived_session_days,
                retention.backup_files_days,
                retention.sweep_interval_hours,
            );
            println!(
                "cutoffs now: diagnostics ≤ {} · benchmark runs ≤ {} · archived ≤ {} · backups ≤ {}",
                scope_cutoff(retention.run_diagnostics_days, &cutoff),
                scope_cutoff(retention.benchmark_runs_days, &cutoff),
                scope_cutoff(retention.archived_session_days, &cutoff),
                scope_cutoff(retention.backup_files_days, &cutoff),
            );
            println!("schedule: the gateway sweeps at startup and every interval; `oxagent memory purge` runs it on demand");
        }
        MemoryAction::Purge {
            older_than_days,
            no_vacuum,
            yes,
            json,
        } => {
            let memory = load_memory(&config).await?;
            let runtime =
                runtime::RuntimeBuilder::from_config_and_store(config.clone(), Arc::clone(&memory))
                    .build()
                    .await?;
            let _ = &config_manager;
            let scope = match older_than_days {
                Some(days) => format!("everything older than {days} day(s)"),
                None => "the configured retention scopes".to_string(),
            };
            let vacuum = !no_vacuum;
            let archived = config.memory.retention.archived_session_days;
            if archived > 0 {
                let note = format!(
                    "archived sessions older than {archived} day(s) will be DELETED (transcript included)"
                );
                if json {
                    eprintln!("warning: {note}");
                } else {
                    println!("{note}");
                }
            }
            if !yes
                && !confirm_destructive(
                    &format!(
                        "Run the retention sweep ({scope}{}), then {}? This cannot be undone.",
                        if archived > 0 {
                            ", archived sessions included"
                        } else {
                            ""
                        },
                        if vacuum { "VACUUM" } else { "skip VACUUM" },
                    ),
                    yes,
                )
            {
                println!("Cancelled.");
                return Ok(());
            }
            let report = runtime
                .run_retention_sweep(runtime::retention::SweepOptions {
                    days_override: older_than_days.map(|days| days as u32),
                    vacuum,
                })
                .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report.to_json())?);
                return Ok(());
            }
            println!(
                "swept: {} run event(s), {} run step(s), {} flight receipt(s), {} benchmark run(s), {} archived session(s), {} backup file(s)",
                report.run_events_deleted,
                report.run_steps_deleted,
                report.flight_receipts_deleted,
                report.benchmark_runs_purged,
                report.archived_sessions_deleted,
                report.backup_files_deleted,
            );
            if vacuum {
                if report.vacuumed {
                    println!("vacuum: done");
                } else {
                    println!("vacuum: failed — {}", report.errors.join("; "));
                }
            }
            if let (Some(before), Some(after)) = (report.db_bytes_before, report.db_bytes_after) {
                println!(
                    "database: {} → {} ({})",
                    human_bytes(before),
                    human_bytes(after),
                    human_bytes(before.saturating_sub(after)),
                );
            }
        }
    }
    Ok(())
}

fn scope_cutoff(days: u32, cutoff: &impl Fn(u32) -> String) -> String {
    if days == 0 {
        "keep forever".to_string()
    } else {
        cutoff(days)
    }
}

fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}
