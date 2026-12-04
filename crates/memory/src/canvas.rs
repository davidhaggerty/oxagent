//! Canvas tab persistence as seen through the `Memory` API: durable rows for
//! the desktop Canvas panel and the agent's `canvas` tool. Id + timestamp
//! stamping and input normalization happen at this boundary, so every write
//! surface (the agent tool, the gateway's operator routes) stores the same
//! shape.

use super::*;
use shared::canvas::{CanvasTab, CanvasTabInput};

impl Memory {
    /// Every tab for a session, oldest-first — the strip order.
    pub async fn list_canvas_tabs(&self, session_id: &SessionId) -> Result<Vec<CanvasTab>> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let session_id = session_id.clone();
        spawn_blocking(move || store.list_canvas_tabs(&session_id))
            .await
            .map_err(|error| Error::Memory(format!("canvas tab list join failed: {error}")))?
    }

    /// One tab by id, scoped to its session.
    pub async fn get_canvas_tab(
        &self,
        session_id: &SessionId,
        tab_id: &str,
    ) -> Result<Option<CanvasTab>> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let session_id = session_id.clone();
        let tab_id = tab_id.to_string();
        spawn_blocking(move || store.get_canvas_tab(&session_id, &tab_id))
            .await
            .map_err(|error| Error::Memory(format!("canvas tab get join failed: {error}")))?
    }

    /// Create a tab from raw input — normalization, id, and timestamp
    /// stamping happen here (`CanvasTabInput::normalized`). Returns the
    /// stored row.
    pub async fn create_canvas_tab(
        &self,
        session_id: &SessionId,
        input: CanvasTabInput,
    ) -> Result<CanvasTab> {
        let input = input.normalized()?;
        let now = chrono::Utc::now();
        let tab = CanvasTab {
            id: uuid::Uuid::new_v4().to_string(),
            session_id: session_id.clone(),
            kind: input.kind,
            title: input.title,
            url: input.url,
            content_path: input.content_path,
            source: input.source,
            created_at: now,
            updated_at: now,
        };
        let store_check = self
            .sqlite_store()
            .ok_or_else(|| Error::Memory("sqlite store unavailable".into()))?;
        let tab_check = tab.clone();
        spawn_blocking(move || store_check.upsert_canvas_tab(&tab_check))
            .await
            .map_err(|error| Error::Memory(format!("canvas tab insert join failed: {error}")))??;
        Ok(tab)
    }

    /// Update one tab in place (title/kind/url/content_path), bumping
    /// `updated_at` and preserving `created_at`. `Ok(None)` when the id is
    /// unknown — the caller maps that to its not-found response.
    pub async fn update_canvas_tab(
        &self,
        session_id: &SessionId,
        tab_id: &str,
        input: CanvasTabInput,
    ) -> Result<Option<CanvasTab>> {
        let input = input.normalized()?;
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let session_id = session_id.clone();
        let tab_id = tab_id.to_string();
        spawn_blocking(move || {
            let mut existing = match store.get_canvas_tab(&session_id, &tab_id)? {
                Some(existing) => existing,
                None => return Ok(None),
            };
            existing.kind = input.kind;
            existing.title = input.title;
            existing.url = input.url;
            existing.content_path = input.content_path;
            existing.source = input.source;
            existing.updated_at = chrono::Utc::now();
            store.upsert_canvas_tab(&existing)?;
            Ok(Some(existing))
        })
        .await
        .map_err(|error| Error::Memory(format!("canvas tab update join failed: {error}")))?
    }

    /// Remove one tab; absent rows are a no-op. `Ok(true)` when a row went.
    pub async fn delete_canvas_tab(&self, session_id: &SessionId, tab_id: &str) -> Result<bool> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let session_id = session_id.clone();
        let tab_id = tab_id.to_string();
        spawn_blocking(move || store.delete_canvas_tab(&session_id, &tab_id))
            .await
            .map_err(|error| Error::Memory(format!("canvas tab delete join failed: {error}")))?
    }

    /// Remove every tab for a session, returning the removed rows so the
    /// caller can unlink each row's artifact file.
    pub async fn clear_canvas_tabs(&self, session_id: &SessionId) -> Result<Vec<CanvasTab>> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let session_id = session_id.clone();
        spawn_blocking(move || store.clear_canvas_tabs(&session_id))
            .await
            .map_err(|error| Error::Memory(format!("canvas tab clear join failed: {error}")))?
    }

    /// Retention: keep the newest `keep` tabs per session, returning the
    /// pruned rows (the caller unlinks their artifact files).
    pub async fn prune_canvas_tabs(
        &self,
        session_id: &SessionId,
        keep: usize,
    ) -> Result<Vec<CanvasTab>> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let session_id = session_id.clone();
        spawn_blocking(move || store.prune_canvas_tabs(&session_id, keep))
            .await
            .map_err(|error| Error::Memory(format!("canvas tab prune join failed: {error}")))?
    }
}
