//! Prompt draft persistence: global operator-saved snippets listed,
//! fetched, inserted, updated, and deleted.

use super::*;

impl SqliteMemoryStore {
    /// Every prompt draft, newest first. `query` filters on title, body, and
    /// tags (case-insensitive substring, in Rust — Unicode-aware folding beats
    /// SQLite's ASCII-only LIKE). Global — no session scoping.
    pub fn list_prompt_drafts(&self, query: Option<&str>) -> Result<Vec<PromptDraft>> {
        let conn = self.conn()?;
        list_prompt_drafts(&conn, query)
    }

    /// One prompt draft, or `None` for an unknown id.
    pub fn get_prompt_draft(&self, id: &str) -> Result<Option<PromptDraft>> {
        let conn = self.conn()?;
        get_prompt_draft(&conn, id)
    }

    /// Insert a new draft; the row is returned as stored.
    pub fn insert_prompt_draft(&self, draft: &PromptDraft) -> Result<PromptDraft> {
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        insert_prompt_draft(&tx, draft)?;
        tx.commit().map_err(sqlite_err)?;
        Ok(draft.clone())
    }

    /// Replace a draft's content in place: `id` and `created_at` survive,
    /// `updated_at` bumps. `None` when the id is unknown — the caller maps
    /// that to its not-found response.
    pub fn update_prompt_draft(&self, draft: &PromptDraft) -> Result<Option<PromptDraft>> {
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        let updated = update_prompt_draft(&tx, draft)?;
        tx.commit().map_err(sqlite_err)?;
        if !updated {
            return Ok(None);
        }
        get_prompt_draft(&conn, &draft.id)
    }

    /// Remove a draft; absent rows are a no-op (absent postcondition).
    pub fn delete_prompt_draft(&self, id: &str) -> Result<()> {
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        delete_prompt_draft(&tx, id)?;
        tx.commit().map_err(sqlite_err)
    }
}
