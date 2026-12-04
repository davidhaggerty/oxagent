//! Canvas tab persistence: one durable row per Canvas surface (a loopback
//! browser view, a generated HTML doc, a workspace-file artifact) behind the
//! desktop Canvas panel and the agent's `canvas` tool.

use super::*;
use shared::canvas::CanvasTab;

impl SqliteMemoryStore {
    /// Insert or update one tab row. The id is stamped by the caller; the
    /// upsert keeps a replayed write idempotent (a `show_html` that re-renders
    /// the same tab updates title + `updated_at` in place).
    pub fn upsert_canvas_tab(&self, tab: &CanvasTab) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            &sql("upsert_canvas_tab", &[]),
            params![
                tab.id,
                tab.session_id,
                tab.kind,
                tab.title,
                tab.url,
                tab.content_path,
                tab.source,
                timestamp_string(&tab.created_at),
                timestamp_string(&tab.updated_at),
            ],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// One tab by id, scoped to its session. `None` for an unknown id (or one
    /// belonging to a different session — ids are never cross-session).
    pub fn get_canvas_tab(&self, session_id: &str, tab_id: &str) -> Result<Option<CanvasTab>> {
        let conn = self.conn()?;
        let row = conn
            .query_row(
                &sql("get_canvas_tab", &[]),
                params![session_id, tab_id],
                canvas_tab_row,
            )
            .optional()
            .map_err(sqlite_err)?;
        Ok(row)
    }

    /// Every tab for a session, oldest-first — the snapshot route's order and
    /// the tab strip's rendering order.
    pub fn list_canvas_tabs(&self, session_id: &str) -> Result<Vec<CanvasTab>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(&sql("list_canvas_tabs_after", &[]))
            .map_err(sqlite_err)?;
        let mut rows: Vec<CanvasTab> = stmt
            .query_map(params![session_id], canvas_tab_row)
            .map_err(sqlite_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sqlite_err)?;
        // Newest-first read (shared with the prune) reversed into the
        // canonical oldest-first strip order.
        rows.reverse();
        Ok(rows)
    }

    /// Remove one tab; absent rows are a no-op. `Ok(true)` when a row went.
    pub fn delete_canvas_tab(&self, session_id: &str, tab_id: &str) -> Result<bool> {
        let conn = self.conn()?;
        let deleted = conn
            .execute(&sql("delete_canvas_tab", &[]), params![session_id, tab_id])
            .map_err(sqlite_err)?;
        Ok(deleted > 0)
    }

    /// Remove every tab for a session. Returns the removed rows (the caller
    /// unlinks each row's artifact file) in strip order.
    pub fn clear_canvas_tabs(&self, session_id: &str) -> Result<Vec<CanvasTab>> {
        let removed = self.list_canvas_tabs(session_id)?;
        let conn = self.conn()?;
        conn.execute(&sql("clear_canvas_tabs", &[]), params![session_id])
            .map_err(sqlite_err)?;
        Ok(removed)
    }

    /// Retention: keep the newest `keep` tabs for a session, delete the
    /// older ones, and return them so the caller can unlink their artifact
    /// files (the spool-prune pattern — the file lifecycle follows the row).
    pub fn prune_canvas_tabs(&self, session_id: &str, keep: usize) -> Result<Vec<CanvasTab>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(&sql("list_canvas_tabs_after", &[]))
            .map_err(sqlite_err)?;
        let rows: Vec<CanvasTab> = stmt
            .query_map(params![session_id], canvas_tab_row)
            .map_err(sqlite_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sqlite_err)?;
        if rows.len() <= keep {
            return Ok(Vec::new());
        }
        // The read is newest-first (shared with the retention slice); the
        // pruned tail is reversed back into strip order for the caller.
        let mut pruned: Vec<CanvasTab> = rows[keep..].to_vec();
        pruned.reverse();
        for tab in &pruned {
            conn.execute(&sql("delete_canvas_tab", &[]), params![session_id, tab.id])
                .map_err(sqlite_err)?;
        }
        Ok(pruned)
    }
}

fn canvas_tab_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<CanvasTab> {
    Ok(CanvasTab {
        id: row.get("id")?,
        session_id: row.get("session_id")?,
        kind: row.get("kind")?,
        title: row.get("title")?,
        url: row.get("url")?,
        content_path: row.get("content_path")?,
        source: row.get("source")?,
        created_at: parse_timestamp(&row.get::<_, String>("created_at")?)?,
        updated_at: parse_timestamp(&row.get::<_, String>("updated_at")?)?,
    })
}
