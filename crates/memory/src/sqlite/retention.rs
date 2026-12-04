//! Age-based retention sweeps: the SQL side of `[memory.retention]`.
//!
//! Every scope here deletes only the audit layer (run events, run steps,
//! flight receipts) or explicitly opted-in populations (archived sessions).
//! The live transcript is never swept. All cutoffs are RFC3339 strings using
//! the table's established ordering semantics.

use super::*;

impl SqliteMemoryStore {
    pub fn delete_run_events_before(&self, cutoff: &str) -> Result<usize> {
        let conn = self.conn()?;
        let changed = conn
            .execute(&sql("delete_agent_run_events_before", &[]), params![cutoff])
            .map_err(sqlite_err)?;
        Ok(changed)
    }

    pub fn delete_run_steps_before(&self, cutoff: &str) -> Result<usize> {
        let conn = self.conn()?;
        let changed = conn
            .execute(&sql("delete_agent_run_steps_before", &[]), params![cutoff])
            .map_err(sqlite_err)?;
        Ok(changed)
    }

    pub fn delete_flight_receipts_before(&self, cutoff: &str) -> Result<usize> {
        let conn = self.conn()?;
        let changed = conn
            .execute(&sql("delete_flight_receipts_before", &[]), params![cutoff])
            .map_err(sqlite_err)?;
        Ok(changed)
    }

    /// Archived sessions (`oxagent.archived`) untouched since `cutoff`,
    /// oldest first, bounded by `limit` so one sweep pass deletes a bounded
    /// population and the caller can loop or defer the rest.
    pub(crate) fn list_archived_session_ids_before(
        &self,
        cutoff: &str,
        limit: usize,
    ) -> Result<Vec<SessionId>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("list_archived_session_ids_before", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![cutoff, limit as i64], |row| row.get::<_, String>(0))
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    /// Reclaim freed pages. `VACUUM` rebuilds the database file (it cannot run
    /// inside a transaction), so callers invoke this deliberately — after a
    /// large purge, or from the operator surfaces — never per-tick. The WAL is
    /// checkpoint-truncated both before and after: the pre-checkpoint flushes
    /// the purge's pending writes, but the `VACUUM` itself writes its rebuilt
    /// pages through the WAL — without the post-checkpoint the log file would
    /// stay as large as the data just reclaimed.
    pub fn vacuum(&self) -> Result<()> {
        let conn = self.conn()?;
        conn.execute_batch(
            "PRAGMA wal_checkpoint(TRUNCATE); VACUUM; PRAGMA wal_checkpoint(TRUNCATE);",
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// Refresh the planner's statistics (`PRAGMA optimize`). Cheap and
    /// idempotent — SQLite inspects recent query load and, when warranted,
    /// registers a short-lived ANALYZE. The connection pool is process-long,
    /// so without the sweep riding this the boot-time call in
    /// `initialize()` would be the only one a gateway ever runs.
    pub fn optimize(&self) -> Result<()> {
        let conn = self.conn()?;
        optimize_database(&conn)
    }

    /// Live size profile for the operator surfaces (`memory stats`, the
    /// desktop Data & retention card): total/wal sizes, page counts, and the
    /// freelist share.
    pub fn database_stats(&self) -> Result<DatabaseStats> {
        let conn = self.conn()?;
        let page_count: i64 = conn
            .query_row("PRAGMA page_count", [], |row| row.get(0))
            .map_err(sqlite_err)?;
        let freelist_count: i64 = conn
            .query_row("PRAGMA freelist_count", [], |row| row.get(0))
            .map_err(sqlite_err)?;
        let page_size: i64 = conn
            .query_row("PRAGMA page_size", [], |row| row.get(0))
            .map_err(sqlite_err)?;
        let wal_bytes = self
            .wal_file_path()
            .metadata()
            .map(|m| m.len())
            .unwrap_or(0);
        let db_bytes = self
            .path()
            .metadata()
            .map(|m| m.len())
            .unwrap_or((page_count.max(0) * page_size.max(0)) as u64);
        Ok(DatabaseStats {
            db_bytes,
            wal_bytes,
            page_count: page_count.max(0) as u64,
            freelist_pages: freelist_count.max(0) as u64,
            page_size: page_size.max(0) as u64,
        })
    }
}

/// Live size profile of the SQLite database file.
#[derive(Debug, Clone, Copy, serde::Serialize)]
pub struct DatabaseStats {
    /// Size of the main database file in bytes.
    pub db_bytes: u64,
    /// Size of the `-wal` companion file in bytes (0 when absent).
    pub wal_bytes: u64,
    pub page_count: u64,
    /// Pages on the freelist — deleted-but-not-yet-reclaimed space; `VACUUM`
    /// returns them to the filesystem.
    pub freelist_pages: u64,
    pub page_size: u64,
}
