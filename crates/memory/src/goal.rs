//! Session-goal persistence as seen through the `Memory` API: the durable
//! target row, its change log, and verifier verdicts. The lifecycle state
//! machine lives in `runtime::goal`; this boundary only moves rows so the
//! agent-side brief builder and that service read the same shapes.

use super::*;
use shared::goal::{SessionGoal, SessionGoalEvent, SessionGoalVerification};

impl Memory {
    /// The session's goal row, `None` when no goal is set. Deliberately
    /// metadata-blind: the lazy seed from a locked `oxagent.objective` is the
    /// goal service's job (it also writes the mirror metadata), so a plain
    /// read never mutates.
    pub async fn session_goal(&self, session_id: &SessionId) -> Result<Option<SessionGoal>> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let session_id = session_id.clone();
        spawn_blocking(move || store.get_session_goal(&session_id))
            .await
            .map_err(|error| Error::Memory(format!("session goal get join failed: {error}")))?
    }

    /// Insert or update the session's goal row.
    pub async fn save_session_goal(&self, goal: &SessionGoal) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let goal = goal.clone();
        spawn_blocking(move || store.upsert_session_goal(&goal))
            .await
            .map_err(|error| Error::Memory(format!("session goal save join failed: {error}")))?
    }

    /// Every goal row currently `active` — the goal drain driver's worklist.
    pub async fn active_session_goals(&self) -> Result<Vec<SessionGoal>> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        spawn_blocking(move || store.list_active_session_goals())
            .await
            .map_err(|error| Error::Memory(format!("session goal list join failed: {error}")))?
    }

    /// Goals parked by the failure threshold — the auto-resume sweep's
    /// worklist.
    pub async fn paused_failure_goals(&self) -> Result<Vec<SessionGoal>> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        spawn_blocking(move || store.list_paused_failure_goals())
            .await
            .map_err(|error| Error::Memory(format!("paused goal list join failed: {error}")))?
    }

    /// Retention (`goal_events_days`): delete change-log rows older than the
    /// RFC3339 cutoff. The goal row and verdicts are never touched here —
    /// they live and die with the session.
    pub async fn delete_goal_events_before(&self, cutoff: &str) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let cutoff = cutoff.to_string();
        spawn_blocking(move || store.delete_goal_events_before(&cutoff))
            .await
            .map_err(|error| Error::Memory(format!("goal events prune join failed: {error}")))?
    }

    /// Remove the session's goal row. Returns `false` when no row existed.
    pub async fn remove_session_goal(&self, session_id: &SessionId) -> Result<bool> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let session_id = session_id.clone();
        spawn_blocking(move || store.delete_session_goal(&session_id))
            .await
            .map_err(|error| Error::Memory(format!("session goal delete join failed: {error}")))?
    }

    /// Append one goal change-log entry.
    pub async fn record_goal_event(
        &self,
        session_id: &SessionId,
        kind: &str,
        payload: serde_json::Value,
    ) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let session_id = session_id.clone();
        let kind = kind.to_string();
        let payload_json = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string());
        spawn_blocking(move || store.insert_session_goal_event(&session_id, &kind, &payload_json))
            .await
            .map_err(|error| Error::Memory(format!("goal event join failed: {error}")))?
    }

    /// The session's most recent goal events, newest-first.
    pub async fn goal_events(
        &self,
        session_id: &SessionId,
        limit: usize,
    ) -> Result<Vec<SessionGoalEvent>> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let session_id = session_id.clone();
        spawn_blocking(move || store.list_session_goal_events(&session_id, limit))
            .await
            .map_err(|error| Error::Memory(format!("goal events join failed: {error}")))?
    }

    /// Record one completion verdict.
    pub async fn record_goal_verification(
        &self,
        verification: &SessionGoalVerification,
    ) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let verification = verification.clone();
        spawn_blocking(move || store.insert_session_goal_verification(&verification))
            .await
            .map_err(|error| Error::Memory(format!("goal verification join failed: {error}")))?
    }

    /// The session's most recent completion verdict, `None` before the first.
    pub async fn latest_goal_verification(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<SessionGoalVerification>> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let session_id = session_id.clone();
        spawn_blocking(move || store.latest_session_goal_verification(&session_id))
            .await
            .map_err(|error| {
                Error::Memory(format!("goal verification read join failed: {error}"))
            })?
    }

    /// The verdict recorded for one specific run, `None` when that run has
    /// never been verified — the drain's per-run verification watermark.
    pub async fn goal_verification_for_run(
        &self,
        session_id: &SessionId,
        run_id: &str,
    ) -> Result<Option<SessionGoalVerification>> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let session_id = session_id.clone();
        let run_id = run_id.to_string();
        spawn_blocking(move || store.session_goal_verification_for_run(&session_id, &run_id))
            .await
            .map_err(|error| {
                Error::Memory(format!("goal verification read join failed: {error}"))
            })?
    }

    /// Drop the session's recorded verifier verdicts — a goal set/replace
    /// starts a new goal unverified. Returns the number of rows removed.
    pub async fn clear_goal_verifications(&self, session_id: &SessionId) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let session_id = session_id.clone();
        spawn_blocking(move || store.clear_session_goal_verifications(&session_id))
            .await
            .map_err(|error| {
                Error::Memory(format!("goal verification clear join failed: {error}"))
            })?
    }
}
