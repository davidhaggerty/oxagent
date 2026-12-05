//! `memory_query` — the read-only SQL and curated-rollup tool.
//!
//! The agent's own history, run telemetry, approvals and benchmark cells live
//! in SQLite the agent cannot reach through a shell: the state directory is
//! masked, so `sqlite3 <memory.db>` is refused and a script that opens the file
//! itself reads state the tools never handed out. This is the sanctioned read
//! path instead — the same two entry points the CLI exposes
//! (`oxagent db query`, `oxagent db rollup`), backed by
//! [`memory::query_readonly`], which opens the database `SQLITE_OPEN_READ_ONLY`
//! and admits only a single `SELECT`/`WITH` statement. Nothing here can mutate
//! the store, and every result is bounded.

use async_trait::async_trait;
use serde_json::json;
use shared::error::{Error, Result};
use shared::types::ToolResult;
use std::path::PathBuf;
use std::sync::Arc;
use tools::{Tool, ToolContext, ToolSchema};

/// Rows returned when the caller names no limit, and the ceiling it may ask for.
const DEFAULT_ROW_LIMIT: usize = 200;
const MAX_ROW_LIMIT: usize = 1_000;

/// Result budget. A wide analytics query can return far more text than a turn
/// wants to carry; the runner's own truncation would cut mid-row, so this caps
/// on a row boundary and says so.
const MAX_OUTPUT_CHARS: usize = 24_000;

/// What the caller asked for: one raw statement or one named rollup.
enum Question {
    Sql(String),
    Rollup(String),
}

#[derive(Debug)]
pub struct MemoryQueryTool {
    store: Arc<memory::Store>,
}

impl MemoryQueryTool {
    pub fn new(store: Arc<memory::Store>) -> Self {
        Self { store }
    }

    /// One statement per call. `query_readonly` prepares the text it is given,
    /// so a batch would silently run only its first statement — refuse instead
    /// of answering a question the caller did not ask.
    fn one_statement(sql: &str) -> Result<&str> {
        let trimmed = sql.trim().trim_end_matches(';').trim();
        if trimmed.is_empty() {
            return Err(Error::Tool(
                "memory_query needs a SQL statement".to_string(),
            ));
        }
        if trimmed.contains(';') {
            return Err(Error::Tool(
                "memory_query runs one statement per call — split the batch into separate calls"
                    .to_string(),
            ));
        }
        Ok(trimmed)
    }

    fn row_limit(params: &serde_json::Value) -> usize {
        params
            .get("limit")
            .and_then(serde_json::Value::as_u64)
            .map(|limit| (limit as usize).clamp(1, MAX_ROW_LIMIT))
            .unwrap_or(DEFAULT_ROW_LIMIT)
    }

    fn catalog() -> String {
        let mut out = String::from("Curated rollups (pass one as `rollup`):\n");
        for rollup in memory::ROLLUPS {
            out.push_str(&format!("- {} — {}\n", rollup.name, rollup.summary));
        }
        out
    }
}

/// Render rows as a tab-separated table under their column names, on a row
/// boundary and inside [`MAX_OUTPUT_CHARS`].
fn render(rows: &[memory::QueryRow], shown: usize) -> String {
    if rows.is_empty() {
        return "0 rows".to_string();
    }
    let header = rows[0]
        .iter()
        .map(|(name, _)| name.clone())
        .collect::<Vec<_>>()
        .join("\t");
    let mut out = header;
    out.push('\n');
    for row in rows.iter().take(shown) {
        let line = row
            .iter()
            .map(|(_, value)| cell(value))
            .collect::<Vec<_>>()
            .join("\t");
        if out.len() + line.len() + 1 > MAX_OUTPUT_CHARS {
            out.push_str("... (row cap reached — narrow the query)\n");
            break;
        }
        out.push_str(&line);
        out.push('\n');
    }
    if rows.len() > shown {
        out.push_str(&format!("... showing {} of {} rows\n", shown, rows.len()));
    }
    out
}

fn cell(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Null => "NULL".to_string(),
        other => other.to_string(),
    }
}

#[async_trait]
impl Tool for MemoryQueryTool {
    fn name(&self) -> &str {
        "memory_query"
    }

    fn concurrency(&self) -> tools::ToolConcurrency {
        tools::ToolConcurrency::Parallel
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            "Query this instance's memory database read-only: runs, run steps, run events, command approvals, benchmark cells, sessions. Pass `sql` for one SELECT/WITH statement, or `rollup` for a curated report (`rollup: \"list\"` names them). Start session triage with `session_overview` and use `diagnostics_schema` to discover supported table columns before writing SQL. Writes, DDL and multi-statement batches are refused. Prefer aggregates and narrow WHERE clauses; results are capped. `messages.content` is raw transcript text and can hold whatever a past tool printed.",
            json!({
                "type": "object",
                "properties": {
                    "sql": {"type": "string"},
                    "rollup": {"type": "string"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 1_000}
                },
                "additionalProperties": false
            }),
        )
    }

    async fn execute(&self, _ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let sql = params
            .get("sql")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let rollup = params
            .get("rollup")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let question = match (sql, rollup) {
            (Some(sql), None) => Question::Sql(Self::one_statement(sql)?.to_string()),
            (None, Some(name)) => Question::Rollup(name.to_string()),
            (Some(_), Some(_)) => {
                return Err(Error::Tool(
                    "memory_query accepts exactly one of `sql` or `rollup`".to_string(),
                ))
            }
            (None, None) => {
                return Err(Error::Tool(
                    "memory_query needs `sql` (one SELECT/WITH statement) or `rollup` (a curated report; `\"list\"` names them)".to_string(),
                ))
            }
        };

        // The catalog is answered without touching the database, so listing
        // works even where the store is in-process and pathless.
        if let Question::Rollup(name) = &question {
            if name == "list" {
                return Ok(ToolResult {
                    tool_name: self.name().to_string(),
                    output: Self::catalog(),
                    error: None,
                    data: None,
                });
            }
        }

        let Some(path) = self.store.path().map(PathBuf::from) else {
            return Err(Error::Tool(
                "memory_query needs a file-backed memory store; this instance runs in-process"
                    .to_string(),
            ));
        };
        let rows = tokio::task::spawn_blocking(move || match question {
            Question::Sql(sql) => memory::query_readonly(&path, &sql).map_err(|error| match error {
                Error::Memory(message)
                    if message.starts_with("Failed to prepare query: no such column:")
                        || message.starts_with("Failed to prepare query: no such table:") =>
                {
                    Error::Memory(format!(
                        "{message}. Use `memory_query` with rollup `diagnostics_schema` to check session and run table columns."
                    ))
                }
                other => other,
            }),
            Question::Rollup(name) => memory::run_rollup(&path, &name),
        })
        .await
        .map_err(|error| Error::Tool(format!("memory_query task failed: {error}")))??;

        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output: render(&rows, Self::row_limit(&params)),
            error: None,
            data: None,
        })
    }
}

/// Factory for the memory-query tool. Registered by the runtime facade;
/// `tools.disabled` (the scoped-child allowlist path) holds it out.
pub fn memory_query_tools(store: Arc<memory::Store>) -> Vec<Arc<dyn Tool>> {
    vec![Arc::new(MemoryQueryTool::new(store))]
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::types::{Message, MessageRole};
    use tempfile::tempdir;

    /// The temp dir is returned alongside the store: `query_readonly` opens the
    /// file by path, so the directory must outlive the handle the caller holds.
    async fn seeded_store() -> (tempfile::TempDir, Arc<memory::Store>) {
        let dir = tempdir().unwrap();
        let store = Arc::new(memory::Store::from(
            memory::Memory::load_persistent(dir.path().join("query.db"))
                .await
                .unwrap(),
        ));
        store
            .create_session("alpha".to_string(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        for text in ["first", "second", "third", "fourth"] {
            store
                .append_message(
                    &"alpha".to_string(),
                    Message {
                        reasoning_ms: None,
                        id: None,
                        role: MessageRole::User,
                        content: text.to_string(),
                        timestamp: chrono::Utc::now(),
                        tool_calls: None,
                        tool_results: None,
                        attachments: Vec::new(),
                        tool_call_id: None,
                        reasoning_content: None,
                        model: None,
                        held: false,
                        origin: None,
                    },
                )
                .await;
        }
        (dir, store)
    }

    #[tokio::test]
    async fn schema_errors_point_to_the_diagnostics_catalog() {
        let (_dir, store) = seeded_store().await;
        let tool = MemoryQueryTool::new(store);
        for sql in ["SELECT missing FROM sessions", "SELECT * FROM absent"] {
            let error = tool
                .execute(context(), json!({"sql": sql}))
                .await
                .unwrap_err();
            assert!(error.to_string().contains("diagnostics_schema"), "{error}");
        }
        let schema = tool
            .execute(
                context(),
                json!({"rollup": "diagnostics_schema", "limit": 200}),
            )
            .await
            .unwrap();
        assert!(schema.output.contains("tool_results_json"));
    }

    fn context() -> tools::ToolContext {
        tools::ToolContext {
            session_id: "s".to_string(),
            user_id: None,
            channel: "api".to_string(),
            workspace: std::path::PathBuf::from("/tmp"),
            config: Arc::new(config::Config::default()),
            run_id: None,
            tool_call_id: None,
            approval_broker: None,
            approved_command_prefixes: Vec::new(),
            command_policy: None,
            orchestrator: None,
            consult_broker: None,
            router_probe: None,
            benchmark_broker: None,
            benchmark_control: None,
            wave_channel: None,
            approval_policy_override: None,
            sandbox_mode_override: None,
            additional_workspaces: Vec::new(),
            context_window: None,
            context_pressure: Default::default(),
            plan_mode: false,
            process_jobs: None,
        }
    }

    async fn run(store: Arc<memory::Store>, params: serde_json::Value) -> Result<String> {
        let tool = MemoryQueryTool::new(store);
        Ok(tool.execute(context(), params).await?.output)
    }

    #[tokio::test]
    async fn a_select_answers_with_named_columns() {
        let (_dir, store) = seeded_store().await;
        let output = run(
            store,
            json!({"sql": "SELECT COUNT(*) AS messages FROM messages"}),
        )
        .await
        .unwrap();
        assert!(output.starts_with("messages"), "{output}");
        assert!(output.contains('4'), "{output}");
    }

    #[tokio::test]
    async fn a_write_is_refused() {
        let (_dir, store) = seeded_store().await;
        let error = run(store, json!({"sql": "DELETE FROM messages"}))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("non-SELECT"), "{error}");
    }

    #[tokio::test]
    async fn a_second_statement_is_refused() {
        let (_dir, store) = seeded_store().await;
        let error = run(store, json!({"sql": "SELECT 1; DELETE FROM messages"}))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("one statement"), "{error}");
    }

    #[tokio::test]
    async fn rows_are_capped_and_the_output_says_so() {
        let (_dir, store) = seeded_store().await;
        let output = run(
            store,
            json!({"sql": "SELECT id FROM messages ORDER BY id", "limit": 2}),
        )
        .await
        .unwrap();
        assert!(output.contains("showing 2 of 4 rows"), "{output}");
    }

    #[tokio::test]
    async fn a_rollup_runs_by_name() {
        // The fixture holds messages but no runs, so the report is empty: what
        // this pins is that the name resolves and its statement executes
        // through the tool (the memory crate pins each rollup's columns).
        let (_dir, store) = seeded_store().await;
        let output = run(Arc::clone(&store), json!({"rollup": "usage_by_model"}))
            .await
            .unwrap();
        assert_eq!(output, "0 rows");
        let error = run(store, json!({"rollup": "not_a_rollup"}))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("Unknown rollup"), "{error}");
        assert!(error.contains("usage_by_model"), "{error}");
    }

    #[tokio::test]
    async fn listing_rollups_names_every_one() {
        let (_dir, store) = seeded_store().await;
        let output = run(store, json!({"rollup": "list"})).await.unwrap();
        for rollup in memory::ROLLUPS {
            assert!(
                output.contains(rollup.name),
                "{output} must name {}",
                rollup.name
            );
        }
    }

    #[tokio::test]
    async fn exactly_one_question_is_required() {
        let (_dir, store) = seeded_store().await;
        let both = run(
            Arc::clone(&store),
            json!({"sql": "SELECT 1", "rollup": "usage_by_model"}),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(both.contains("exactly one"), "{both}");
        let neither = run(store, json!({})).await.unwrap_err().to_string();
        assert!(neither.contains("needs `sql`"), "{neither}");
    }
}
