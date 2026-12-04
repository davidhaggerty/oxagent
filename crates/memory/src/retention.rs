//! Retention facade: async wrappers over the age-sweep SQL plus the live
//! database size profile. `runtime::retention` composes these into the
//! operator-facing sweep (`/api/v1/memory-settings`, `oxagent memory purge`).

use super::*;

/// Re-exported for the operator surfaces that render the size profile.
pub use sqlite::DatabaseStats;

impl Memory {
    pub async fn delete_run_events_before(&self, cutoff: String) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        spawn_blocking(move || store.delete_run_events_before(&cutoff))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn delete_run_steps_before(&self, cutoff: String) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        spawn_blocking(move || store.delete_run_steps_before(&cutoff))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn delete_flight_receipts_before(&self, cutoff: String) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        spawn_blocking(move || store.delete_flight_receipts_before(&cutoff))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn archived_session_ids_before(
        &self,
        cutoff: String,
        limit: usize,
    ) -> Result<Vec<SessionId>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || store.list_archived_session_ids_before(&cutoff, limit))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Reclaim freed pages (checkpoint-truncate the WAL, then `VACUUM`).
    pub async fn vacuum(&self) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        spawn_blocking(move || store.vacuum())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Refresh the planner's statistics (`PRAGMA optimize`) — the sweep
    /// cadence's cheap housekeeping step, between the purges and the size
    /// profile.
    pub async fn optimize(&self) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        spawn_blocking(move || store.optimize())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn database_stats(&self) -> Result<Option<DatabaseStats>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(None);
        };
        spawn_blocking(move || store.database_stats())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
            .map(Some)
    }
}
