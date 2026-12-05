//! Catalog persistence: prompt assets and built-in system prompts
//! plus recovery-profile definitions and the active-profile choice.

use super::*;

impl SqliteMemoryStore {
    /// List every prompt asset, including internal runtime templates. The
    /// catalog is written by the built-in import at store initialization and
    /// read by the catalog test; nothing in the product reads it.
    #[cfg(test)]
    pub(crate) fn list_prompt_assets(&self) -> Result<Vec<PromptAssetRow>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(&sql("list_prompt_assets", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map([], prompt_asset_from_row)
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    /// List user-selectable system prompt assets.
    pub fn list_system_prompts(&self) -> Result<Vec<PromptAssetRow>> {
        let conn = self.conn()?;
        Self::list_system_prompts_on(&conn)
    }

    pub(super) fn list_system_prompts_on(conn: &Connection) -> Result<Vec<PromptAssetRow>> {
        let mut stmt = conn
            .prepare(&sql("list_system_prompts", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map([], prompt_asset_from_row)
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    pub fn get_prompt_asset(&self, id: &str) -> Result<Option<PromptAssetRow>> {
        let conn = self.conn()?;
        conn.query_row(
            &sql("get_prompt_asset", &[]),
            params![id],
            prompt_asset_from_row,
        )
        .optional()
        .map_err(sqlite_err)
    }

    pub fn list_recovery_profiles(&self) -> Result<Vec<RecoveryProfileRow>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(&sql("list_recovery_profiles", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map([], recovery_profile_from_row)
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    pub fn get_recovery_profile(&self, id: &str) -> Result<Option<RecoveryProfileRow>> {
        let conn = self.conn()?;
        conn.query_row(
            &sql("get_recovery_profile", &[]),
            params![id],
            recovery_profile_from_row,
        )
        .optional()
        .map_err(sqlite_err)
    }

    pub(crate) fn get_active_recovery_profile_id(&self) -> Result<Option<String>> {
        let conn = self.conn()?;
        // The v37 FK (ON DELETE SET NULL) can leave the value NULL in a
        // present row — read it as Option<String> rather than String so a
        // cleared setting reads back as None instead of an invalid-column
        // error. `.optional()` handles the no-row case; the NULL column value
        // is collapsed by the inner Option.
        conn.query_row(&sql("get_active_recovery_profile_id", &[]), [], |row| {
            row.get::<_, Option<String>>(0)
        })
        .optional()
        .map_err(sqlite_err)
        .map(|maybe| maybe.flatten())
    }

    pub fn set_active_recovery_profile_id(&self, id: &str) -> Result<()> {
        if self.get_recovery_profile(id)?.is_none() {
            return Err(Error::Memory(format!("unknown recovery profile '{id}'")));
        }
        let conn = self.conn()?;
        conn.execute(
            &sql("set_active_recovery_profile_id", &[]),
            rusqlite::named_params! {
                ":active_profile_id": id,
                ":updated_at": timestamp_string(&chrono::Utc::now()),
            },
        )
        .map_err(sqlite_err)?;
        Ok(())
    }
}
