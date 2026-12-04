//! Swarm Crew persistence: named, saved swarm launch presets (schema v59).

use super::*;

impl SqliteMemoryStore {
    /// Insert or update a Crew by its (unique) name. The service owns payload
    /// validation; this is a plain typed write.
    pub fn upsert_swarm_preset(&self, id: &str, name: &str, payload_json: &str) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            &sql("upsert_swarm_preset", &[]),
            rusqlite::named_params! {
                ":id": id,
                ":name": name,
                ":payload_json": payload_json,
                ":updated_at": timestamp_string(&chrono::Utc::now()),
            },
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// Delete a Crew by id.
    pub fn delete_swarm_preset(&self, id: &str) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(&sql("delete_swarm_preset", &[]), params![id])
            .map_err(sqlite_err)?;
        Ok(())
    }

    /// Delete a Crew by name (CLI convenience).
    pub(crate) fn delete_swarm_preset_by_name(&self, name: &str) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(&sql("delete_swarm_preset_by_name", &[]), params![name])
            .map_err(sqlite_err)?;
        Ok(())
    }

    /// All Crews, name-sorted (stable list order).
    pub fn list_swarm_presets(&self) -> Result<Vec<SwarmPresetRow>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(&sql("list_swarm_presets", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map([], map_swarm_preset_row)
            .map_err(sqlite_err)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(sqlite_err)?);
        }
        Ok(out)
    }

    /// One Crew by id.
    pub fn get_swarm_preset(&self, id: &str) -> Result<Option<SwarmPresetRow>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(&sql("get_swarm_preset", &[]))
            .map_err(sqlite_err)?;
        let mut rows = stmt
            .query_map(params![id], map_swarm_preset_row)
            .map_err(sqlite_err)?;
        match rows.next() {
            Some(row) => Ok(Some(row.map_err(sqlite_err)?)),
            None => Ok(None),
        }
    }

    /// One Crew by name.
    pub(crate) fn get_swarm_preset_by_name(&self, name: &str) -> Result<Option<SwarmPresetRow>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(&sql("get_swarm_preset_by_name", &[]))
            .map_err(sqlite_err)?;
        let mut rows = stmt
            .query_map(params![name], map_swarm_preset_row)
            .map_err(sqlite_err)?;
        match rows.next() {
            Some(row) => Ok(Some(row.map_err(sqlite_err)?)),
            None => Ok(None),
        }
    }
}

fn map_swarm_preset_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SwarmPresetRow> {
    Ok(SwarmPresetRow {
        id: row.get("id")?,
        name: row.get("name")?,
        payload_json: row.get("payload_json")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}
