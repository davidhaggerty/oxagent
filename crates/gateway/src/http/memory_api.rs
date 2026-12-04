//! Memory settings — the operator's data-retention surface.
//!
//! Age-based retention is explicit and first-class: the knobs live in
//! `[memory.retention]`, are read/edited here (the PATCH persists through the
//! same validated config reload as the other settings routes), and the same
//! sweep the gateway runs on its schedule is available on demand via the
//! purge route, with an optional `VACUUM` to hand freed pages back to the
//! filesystem.

use super::{json_error, json_value, TransportState};
use axum::{extract::State, http::StatusCode, response::Response, Json};
use serde::Deserialize;
use shared::error::Result;

fn retention_payload(config: &config::Config) -> serde_json::Value {
    let retention = &config.memory.retention;
    serde_json::json!({
        "run_diagnostics_days": retention.run_diagnostics_days,
        "benchmark_runs_days": retention.benchmark_runs_days,
        "archived_session_days": retention.archived_session_days,
        "backup_files_days": retention.backup_files_days,
        "goal_events_days": retention.goal_events_days,
        "sweep_interval_hours": retention.sweep_interval_hours,
    })
}

async fn memory_settings_payload(state: &TransportState) -> Result<serde_json::Value> {
    let config = state.config_snapshot()?;
    let stats = state.runtime.database_stats().await?;
    let last_sweep = state.runtime.last_retention_sweep().await;
    Ok(serde_json::json!({
        "retention": retention_payload(&config),
        "database": stats.map(|stats| serde_json::json!({
            "db_bytes": stats.db_bytes,
            "wal_bytes": stats.wal_bytes,
            "page_count": stats.page_count,
            "freelist_pages": stats.freelist_pages,
            "page_size": stats.page_size,
        })),
        "last_sweep": last_sweep.map(|report| report.to_json()),
    }))
}

pub(super) async fn get_memory_settings(State(state): State<TransportState>) -> Response {
    match memory_settings_payload(&state).await {
        Ok(payload) => json_value(payload),
        Err(error) => json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct MemorySettingsRequest {
    run_diagnostics_days: Option<u32>,
    benchmark_runs_days: Option<u32>,
    archived_session_days: Option<u32>,
    backup_files_days: Option<u32>,
    goal_events_days: Option<u32>,
    sweep_interval_hours: Option<u32>,
}

pub(super) async fn update_memory_settings(
    State(state): State<TransportState>,
    Json(request): Json<MemorySettingsRequest>,
) -> Response {
    let mut config = match state.config_snapshot() {
        Ok(config) => config,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    // `0` is the explicit keep-forever scope off-switch; the interval only
    // clamps the hourly floor (an every-minute sweep would be pure churn).
    if let Some(value) = request.run_diagnostics_days {
        config.memory.retention.run_diagnostics_days = value;
    }
    if let Some(value) = request.benchmark_runs_days {
        config.memory.retention.benchmark_runs_days = value;
    }
    if let Some(value) = request.archived_session_days {
        config.memory.retention.archived_session_days = value;
    }
    if let Some(value) = request.backup_files_days {
        config.memory.retention.backup_files_days = value;
    }
    if let Some(value) = request.goal_events_days {
        config.memory.retention.goal_events_days = value;
    }
    if let Some(value) = request.sweep_interval_hours {
        config.memory.retention.sweep_interval_hours = value;
    }
    if let Err(error) = state.apply_config(config).await {
        return json_error(StatusCode::BAD_REQUEST, error.to_string());
    }
    match memory_settings_payload(&state).await {
        Ok(payload) => json_value(payload),
        Err(error) => json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct MemoryPurgeRequest {
    /// Apply this many-days cutoff to every enabled scope instead of the
    /// configured values. `0` (the default) sweeps exactly what the scheduled
    /// sweep would.
    days_override: Option<u32>,
    /// Reclaim freed pages after the deletions (`VACUUM` + WAL checkpoint).
    /// The operator explicitly asks for the full-file rewrite.
    vacuum: Option<bool>,
}

pub(super) async fn purge_memory(
    State(state): State<TransportState>,
    Json(request): Json<MemoryPurgeRequest>,
) -> Response {
    let options = runtime::retention::SweepOptions {
        days_override: request.days_override,
        vacuum: request.vacuum.unwrap_or(false),
    };
    match state.runtime.run_retention_sweep(options).await {
        Ok(report) => {
            state.runtime.record_last_sweep(report.clone()).await;
            json_value(serde_json::json!({ "purged": report.to_json() }))
        }
        Err(error) => json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    }
}
