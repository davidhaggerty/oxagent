//! Session-goal persistence (goal mode): the durable target row, its
//! append-only change log, and completion-verifier verdicts. One goal row
//! per session; the lifecycle state machine lives in `runtime::goal`, this
//! module is the raw row access both that service and the agent-side brief
//! builder share.

use super::*;
use shared::goal::{
    GoalParkReason, GoalStatus, GoalVerificationSource, SessionGoal, SessionGoalEvent,
    SessionGoalVerification,
};

impl SqliteMemoryStore {
    /// Insert or update the session's goal row. The caller owns the lifecycle
    /// state machine and stamps `updated_at`; the upsert keeps replayed
    /// writes idempotent.
    pub fn upsert_session_goal(&self, goal: &SessionGoal) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            &sql("upsert_session_goal", &[]),
            params![
                goal.session_id,
                goal.objective,
                goal.title,
                goal.status.as_str(),
                goal.token_budget,
                goal.tokens_used,
                goal.time_used_seconds,
                goal.iteration,
                goal.last_run_id,
                goal.last_run_status,
                goal.last_accounted_run_id,
                goal.consecutive_failures,
                goal.consecutive_verifier_failures,
                goal.consecutive_verdict_rejects,
                goal.consecutive_window_cycles,
                goal.paused_reason.map(GoalParkReason::as_str),
                goal.paused_detail,
                goal.paused_at.map(|at| timestamp_string(&at)),
                goal.iteration_ceiling,
                goal.resume_count,
                goal.auto_resume_count,
                timestamp_string(&goal.created_at),
                timestamp_string(&goal.updated_at),
            ],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// The session's goal row, `None` when no goal is set.
    pub fn get_session_goal(&self, session_id: &str) -> Result<Option<SessionGoal>> {
        let conn = self.conn()?;
        let row = conn
            .query_row(
                &sql("get_session_goal", &[]),
                params![session_id],
                session_goal_row,
            )
            .optional()
            .map_err(sqlite_err)?;
        Ok(row)
    }

    /// Every goal row currently `active` — the goal drain driver's worklist.
    pub(crate) fn list_active_session_goals(&self) -> Result<Vec<SessionGoal>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(&sql("list_active_session_goals", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map([], session_goal_row)
            .map_err(sqlite_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sqlite_err)?;
        Ok(rows)
    }

    /// Goals parked by the failure threshold — the auto-resume sweep's
    /// worklist. Only `paused` + `failure_threshold` rows return; every other
    /// park (operator, iteration cap, verifier outage) stays operator-owned.
    pub(crate) fn list_paused_failure_goals(&self) -> Result<Vec<SessionGoal>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(&sql("list_paused_failure_goals", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map([], session_goal_row)
            .map_err(sqlite_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sqlite_err)?;
        Ok(rows)
    }

    /// Remove the session's goal row (clear/replace). Absent rows are a
    /// no-op; events and verdicts cascade on session delete but survive a
    /// clear so the history stays auditable.
    pub fn delete_session_goal(&self, session_id: &str) -> Result<bool> {
        let conn = self.conn()?;
        let deleted = conn
            .execute(&sql("delete_session_goal", &[]), params![session_id])
            .map_err(sqlite_err)?;
        Ok(deleted > 0)
    }

    /// Append one change-log entry.
    pub fn insert_session_goal_event(
        &self,
        session_id: &str,
        kind: &str,
        payload_json: &str,
    ) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            &sql("insert_session_goal_event", &[]),
            params![
                session_id,
                kind,
                payload_json,
                timestamp_string(&chrono::Utc::now())
            ],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// The session's most recent goal events, newest-first, bounded.
    pub fn list_session_goal_events(
        &self,
        session_id: &str,
        limit: usize,
    ) -> Result<Vec<SessionGoalEvent>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(&sql("list_session_goal_events", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![session_id, limit as i64], session_goal_event_row)
            .map_err(sqlite_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sqlite_err)?;
        Ok(rows)
    }

    /// Record one completion verdict.
    pub(crate) fn insert_session_goal_verification(
        &self,
        verification: &SessionGoalVerification,
    ) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            &sql("insert_session_goal_verification", &[]),
            params![
                verification.id,
                verification.session_id,
                verification.iteration,
                verification.run_id,
                verification.passed,
                verification.reason,
                verification.next_action,
                verification.source.as_str(),
                timestamp_string(&verification.created_at),
            ],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// The session's most recent completion verdict, `None` before the first.
    pub fn latest_session_goal_verification(
        &self,
        session_id: &str,
    ) -> Result<Option<SessionGoalVerification>> {
        let conn = self.conn()?;
        let row = conn
            .query_row(
                &sql("latest_session_goal_verification", &[]),
                params![session_id],
                session_goal_verification_row,
            )
            .optional()
            .map_err(sqlite_err)?;
        Ok(row)
    }

    /// The verdict recorded for one specific run, `None` when that run has
    /// never been verified. The drain's per-run watermark: a run with no
    /// verdict row is re-verified without waiting for another paid turn.
    pub fn session_goal_verification_for_run(
        &self,
        session_id: &str,
        run_id: &str,
    ) -> Result<Option<SessionGoalVerification>> {
        let conn = self.conn()?;
        let row = conn
            .query_row(
                &sql("session_goal_verification_for_run", &[]),
                params![session_id, run_id],
                session_goal_verification_row,
            )
            .optional()
            .map_err(sqlite_err)?;
        Ok(row)
    }

    /// Drop the session's recorded verifier verdicts. A goal set/replace
    /// starts a NEW goal: a verdict belongs to the objective it verified, so
    /// `latest` reads `None` until the new goal earns its own verdict. The
    /// change log keeps the audit trail — every verdict also lands as a
    /// `verification` event.
    pub(crate) fn clear_session_goal_verifications(&self, session_id: &str) -> Result<usize> {
        let conn = self.conn()?;
        let deleted = conn
            .execute(
                &sql("clear_session_goal_verifications", &[]),
                params![session_id],
            )
            .map_err(sqlite_err)?;
        Ok(deleted)
    }

    /// Retention (`goal_events_days`): delete change-log rows older than the
    /// RFC3339 cutoff. The goal row and verdicts are never touched here —
    /// they live and die with the session.
    pub fn delete_goal_events_before(&self, cutoff: &str) -> Result<usize> {
        let conn = self.conn()?;
        let deleted = conn
            .execute(&sql("delete_goal_events_before", &[]), params![cutoff])
            .map_err(sqlite_err)?;
        Ok(deleted)
    }
}

fn session_goal_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionGoal> {
    let status: String = row.get("status")?;
    let paused_reason: Option<String> = row.get("paused_reason")?;
    let paused_at: Option<String> = row.get("paused_at")?;
    Ok(SessionGoal {
        session_id: row.get("session_id")?,
        objective: row.get("objective")?,
        title: row.get("title")?,
        status: GoalStatus::parse(&status).unwrap_or(GoalStatus::Paused),
        token_budget: row.get("token_budget")?,
        tokens_used: row.get("tokens_used")?,
        time_used_seconds: row.get("time_used_seconds")?,
        iteration: row.get("iteration")?,
        last_run_id: row.get("last_run_id")?,
        last_run_status: row.get("last_run_status")?,
        last_accounted_run_id: row.get("last_accounted_run_id")?,
        consecutive_failures: row.get("consecutive_failures")?,
        consecutive_verifier_failures: row.get("consecutive_verifier_failures")?,
        consecutive_verdict_rejects: row.get("consecutive_verdict_rejects")?,
        consecutive_window_cycles: row.get("consecutive_window_cycles")?,
        paused_reason: paused_reason.as_deref().and_then(GoalParkReason::parse),
        paused_detail: row.get("paused_detail")?,
        paused_at: paused_at.map(|at| parse_timestamp(&at)).transpose()?,
        iteration_ceiling: row.get("iteration_ceiling")?,
        resume_count: row.get("resume_count")?,
        auto_resume_count: row.get("auto_resume_count")?,
        created_at: parse_timestamp(&row.get::<_, String>("created_at")?)?,
        updated_at: parse_timestamp(&row.get::<_, String>("updated_at")?)?,
    })
}

fn session_goal_event_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionGoalEvent> {
    Ok(SessionGoalEvent {
        id: row.get("id")?,
        session_id: row.get("session_id")?,
        kind: row.get("kind")?,
        payload_json: row.get("payload_json")?,
        created_at: parse_timestamp(&row.get::<_, String>("created_at")?)?,
    })
}

fn session_goal_verification_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<SessionGoalVerification> {
    let source: String = row.get("source")?;
    Ok(SessionGoalVerification {
        id: row.get("id")?,
        session_id: row.get("session_id")?,
        iteration: row.get("iteration")?,
        run_id: row.get("run_id")?,
        passed: row.get::<_, i64>("passed")? != 0,
        reason: row.get("reason")?,
        next_action: row.get("next_action")?,
        source: GoalVerificationSource::parse(&source).unwrap_or_default(),
        created_at: parse_timestamp(&row.get::<_, String>("created_at")?)?,
    })
}
