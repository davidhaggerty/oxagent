//! Brain Router run persistence: launch rows, status transitions,
//! session listings, active-run scans, and decision search.

use super::*;

impl SqliteMemoryStore {
    /// Insert or replace a router run row. Stamps the launch fields + the
    /// routing decision. Mirrors `upsert_swarm_run`'s INSERT OR REPLACE shape.
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_router_run(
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
        let conn = self.conn()?;
        conn.execute(
            &sql("upsert_router_run", &[]),
            params![
                run_id,
                session_id,
                message_excerpt,
                status,
                chosen_agent,
                chosen_role,
                strategy,
                confidence,
                rationale,
                router_tokens,
                router_latency_ms,
                timestamp_string(created_at),
                opt_timestamp_string(finished_at),
            ],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// Targeted status transition — touches only mutable columns, preserving
    /// the launch fields + routing decision. Mirrors `update_swarm_run_status`.
    pub fn update_router_run_status(
        &self,
        run_id: &str,
        status: &str,
        finished_at: Option<&Timestamp>,
        run_tokens: Option<i64>,
        run_latency_ms: Option<i64>,
        error: Option<&str>,
    ) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            &sql("update_router_run_status", &[]),
            params![
                status,
                opt_timestamp_string(finished_at),
                run_tokens,
                run_latency_ms,
                error,
                run_id,
            ],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// Read a single router run by id.
    pub fn get_router_run(&self, run_id: &str) -> Result<Option<RouterRunRow>> {
        let conn = self.conn()?;
        let row = conn
            .query_row(
                &sql("get_router_run", &[]),
                params![run_id],
                router_row_from,
            )
            .optional()
            .map_err(sqlite_err)?;
        Ok(row)
    }

    /// List router runs for a session, most-recent first.
    pub fn list_router_runs_for_session(
        &self,
        session_id: &str,
        limit: i64,
    ) -> Result<Vec<RouterRunRow>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(&sql("list_router_runs_for_session", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![session_id, limit], router_row_from)
            .map_err(sqlite_err)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(sqlite_err)?);
        }
        Ok(out)
    }

    /// All non-terminal router runs — for startup recovery.
    pub fn list_active_router_runs(&self) -> Result<Vec<RouterRunRow>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(&sql("list_active_router_runs", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt.query_map([], router_row_from).map_err(sqlite_err)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(sqlite_err)?);
        }
        Ok(out)
    }

    /// Keyword scan over routing decisions for `recall_sessions`: matches a
    /// decision's rationale, message excerpt, chosen agent, or strategy —
    /// the read path that makes "why this brain" searchable alongside
    /// messages. Hidden sessions excluded (the #757 rule). Newest first,
    /// bounded by `limit`.
    pub fn search_router_decisions(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<RouterDecisionSearchHit>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(&sql("search_router_decisions", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![query, limit as i64], |row| {
                Ok(RouterDecisionSearchHit {
                    run_id: row.get("run_id")?,
                    session_id: row.get("session_id")?,
                    title: row.get("title")?,
                    chosen_agent: row.get("chosen_agent")?,
                    chosen_role: row.get("chosen_role")?,
                    strategy: row.get("strategy")?,
                    confidence: row.get("confidence")?,
                    rationale: row.get("rationale")?,
                    message_excerpt: row.get("message_excerpt")?,
                    created_at: row.get("created_at")?,
                })
            })
            .map_err(sqlite_err)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(sqlite_err)?);
        }
        Ok(out)
    }
}
