//! `GET /api/v1/usage-stats` — the operator usage-stats rollup (token + cache
//! spend across the interactive and benchmark surfaces, per model, plus the
//! day-bucketed activity series). A pure read through
//! `runtime::usage_stats`, the single source shared with the CLI `oxagent
//! usage`.
//!
//! `GET /api/v1/agent-runs/:run_id/usage` — one run's cost drill-down. The
//! line it leads with is the transcript's durable run-cost line for that run,
//! reduced by the same function from the same usage frames, so the two
//! surfaces cannot disagree; the per-call rows beneath it are the calls the
//! line counted.

use super::{json_error, json_error_message, json_response, TransportState};
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::Response,
};
use shared::api::UsageStatsQuery;

/// `GET /api/v1/usage-stats?since=&until=` — both bounds are inclusive UTC
/// dates (`YYYY-MM-DD`); omitted means unbounded on that side. Prices the
/// rollup from the live config snapshot's `[cost]` overrides.
pub(super) async fn get_usage_stats(
    State(state): State<TransportState>,
    Query(query): Query<UsageStatsQuery>,
) -> Response {
    let config = match state.config_snapshot() {
        Ok(config) => config,
        Err(error) => return json_error_message(error),
    };
    match state
        .analytics_service()
        .usage_stats(query.since, query.until, &config.cost)
        .await
    {
        Ok(stats) => json_response(stats),
        Err(error) => json_error_message(error),
    }
}

/// `GET /api/v1/agent-runs/:run_id/usage` — one run's cost drill-down: the
/// run's identity, the durable cost line the transcript hangs under that run's
/// answer, and the per-call rows the line was folded from.
///
/// The line is `runtime::run_usage::reduce_run` over the run's usage frames —
/// the same reduction the transcript's `/oxloop` payload goes through — so the
/// drill-down and the transcript report one number, not two that agree. A
/// `run_id` the store does not hold is a 404, not an empty line: an absent run
/// and a run that spent nothing are different facts.
pub(super) async fn get_agent_run_usage(
    State(state): State<TransportState>,
    Path(run_id): Path<String>,
) -> Response {
    match state.analytics_service().run_usage_detail(&run_id).await {
        Ok(Some(detail)) => json_response(detail),
        Ok(None) => json_error(
            StatusCode::NOT_FOUND,
            format!("No agent run with id {run_id}"),
        ),
        Err(error) => json_error_message(error),
    }
}
