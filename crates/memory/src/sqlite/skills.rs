//! Agent-skill override persistence: per-scope enabled state for
//! discovered skill packages.

use super::*;

impl SqliteMemoryStore {
    /// Record the operator's enabled/disabled choice for a discovered skill.
    /// `scope` is the lowercase wire label (`bundled` | `user` | `workspace`).
    pub fn upsert_skill_override(&self, scope: &str, name: &str, enabled: bool) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            &sql("upsert_skill_override", &[]),
            params![scope, name, if enabled { 1 } else { 0 }],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// Every override row as `(scope, name, enabled)`. Used to layer enabled
    /// state onto a discovered catalog in one pass.
    pub(crate) fn read_skill_overrides(&self) -> Result<Vec<(String, String, bool)>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(&sql("read_skill_overrides", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map([], |row| {
                let scope: String = row.get(0)?;
                let name: String = row.get(1)?;
                let enabled: i64 = row.get(2)?;
                Ok((scope, name, enabled != 0))
            })
            .map_err(sqlite_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sqlite_err)
    }
}
