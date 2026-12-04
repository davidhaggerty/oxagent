//! Brain Router run persistence facade: launch rows, status
//! transitions, session listings, decision search — the `Memory`
//! view over the router_runs table.

use super::*;

impl Memory {
    /// Persist or update a router run row.
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_router_run(
        &self,
        run_id: &str,
        session_id: &str,
        message_excerpt: &str,
        status: &str,
        chosen_agent: Option<&str>,
        chosen_role: Option<&str>,
        strategy: Option<&str>,
        confidence: Option<f64>,
        rationale: Option<&str>,
        router_tokens: Option<i64>,
        router_latency_ms: Option<i64>,
        created_at: &Timestamp,
        finished_at: Option<&Timestamp>,
    ) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        let run_id = run_id.to_string();
        let session_id = session_id.to_string();
        let message_excerpt = message_excerpt.to_string();
        let status = status.to_string();
        let chosen_agent = chosen_agent.map(String::from);
        let chosen_role = chosen_role.map(String::from);
        let strategy = strategy.map(String::from);
        let rationale = rationale.map(String::from);
        let created_at = *created_at;
        let finished_at = finished_at.copied();
        spawn_blocking(move || {
            store.upsert_router_run(
                &run_id,
                &session_id,
                &message_excerpt,
                &status,
                chosen_agent.as_deref(),
                chosen_role.as_deref(),
                strategy.as_deref(),
                confidence,
                rationale.as_deref(),
                router_tokens,
                router_latency_ms,
                &created_at,
                finished_at.as_ref(),
            )
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Targeted status transition — preserves launch fields. See
    /// [`SqliteMemoryStore::update_router_run_status`].
    pub async fn update_router_run_status(
        &self,
        run_id: &str,
        status: &str,
        finished_at: Option<&Timestamp>,
        run_tokens: Option<i64>,
        run_latency_ms: Option<i64>,
        error: Option<&str>,
    ) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        let run_id = run_id.to_string();
        let status = status.to_string();
        let finished_at = finished_at.copied();
        let error = error.map(String::from);
        spawn_blocking(move || {
            store.update_router_run_status(
                &run_id,
                &status,
                finished_at.as_ref(),
                run_tokens,
                run_latency_ms,
                error.as_deref(),
            )
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Read a single router run.
    pub async fn get_router_run(&self, run_id: &str) -> Result<Option<sqlite::RouterRunRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(None);
        };
        let run_id = run_id.to_string();
        spawn_blocking(move || store.get_router_run(&run_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// List router runs for a session.
    pub async fn list_router_runs_for_session(
        &self,
        session_id: &str,
        limit: i64,
    ) -> Result<Vec<sqlite::RouterRunRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        let session_id = session_id.to_string();
        spawn_blocking(move || store.list_router_runs_for_session(&session_id, limit))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Keyword scan over routing decisions — the `recall_sessions` + gateway
    /// session-search read path that makes "why this brain" searchable
    /// alongside messages. Same posture as `search_messages`: best-effort —
    /// a failed scan logs and returns empty, never failing the caller. No-op
    /// on a non-SQLite store.
    pub async fn search_router_decisions(
        &self,
        query: &str,
        limit: usize,
    ) -> Vec<RouterDecisionSearchHit> {
        let Some(store) = self.sqlite_store() else {
            return Vec::new();
        };
        let query = query.trim();
        if query.is_empty() || limit == 0 {
            return Vec::new();
        }
        let query = query.to_string();
        spawn_blocking(move || match store.search_router_decisions(&query, limit) {
            Ok(hits) => hits,
            Err(error) => {
                warn!(query = %query, ?error, "Failed to search router decisions");
                Vec::new()
            }
        })
        .await
        .unwrap_or_default()
    }

    /// All non-terminal router runs — for startup recovery.
    pub async fn list_active_router_runs(&self) -> Result<Vec<sqlite::RouterRunRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || store.list_active_router_runs())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }
}
