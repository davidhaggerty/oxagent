//! `todo` — the agent-maintained progress list, in OxAgent's native shape.
//!
//! The model provides the full updated list each call (idempotent replace, not
//! incremental patches — simpler, no index bugs). The mechanism is shared with
//! [`update_plan`](super::update_plan) in [`super::plan_shape`]: the row limit,
//! per-row validation, the rendered summary, and the `data["todos"]` payload
//! the runner persists to session metadata (`oxagent.todos`) so the list
//! survives context compaction and is re-injected into the session brief every
//! turn. That external scratchpad is the core long-horizon win: progress that
//! doesn't live only in a shrinking context window.
//!
//! This file owns only what the native shape decides — the param names
//! (`todos`/`title`) and the words in the refusal.

use super::*;

#[derive(Debug, Deserialize)]
struct TodoParams {
    todos: Vec<TodoInput>,
}

#[derive(Debug, Deserialize)]
struct TodoInput {
    title: String,
    #[serde(default = "default_status")]
    status: String,
    #[serde(default)]
    note: Option<String>,
}

/// `todo`'s vocabulary: its wire shape already speaks the internal one, so only
/// the nouns and the summary line differ from `update_plan`'s.
const DIALECT: PlanDialect = PlanDialect {
    tool: "todo",
    row: "item",
    rows: "items",
    field: "title",
    status_help: "'pending', 'in_progress', or 'done'",
    headline: "Updated progress",
    done: "done",
};

/// `completed` is the `update_plan` spelling, and a model that learned that
/// shape sends it here too. The alias is unambiguous — there is no partial
/// "completed" — so rejecting it costs a turn to teach a spelling the tool
/// already knows; the row is stored and echoed as `done`.
fn todo_status(status: &str) -> &str {
    match status {
        "completed" => "done",
        other => other,
    }
}

#[derive(Debug, Clone)]
pub(crate) struct TodoTool;

#[async_trait]
impl Tool for TodoTool {
    fn name(&self) -> &str {
        "todo"
    }

    fn concurrency(&self) -> crate::ToolConcurrency {
        crate::ToolConcurrency::Parallel
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            include_str!("../../../../prompts/todo-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "todos": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "title": {
                                    "type": "string"
                                },
                                "status": {
                                    "type": "string",
                                    "enum": ["pending", "in_progress", "done"]
                                },
                                "note": {
                                    "type": "string"
                                }
                            },
                            "required": ["title", "status"]
                        }
                    }
                },
                "required": ["todos"]
            }),
        )
        .with_short_description("Track the run's todo list.")
    }

    async fn execute(&self, _ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let params: TodoParams =
            serde_json::from_value(params).map_err(|e| invalid_params("todo", &e))?;
        write_plan(
            &DIALECT,
            params
                .todos
                .into_iter()
                .map(|todo| RawPlanRow {
                    text: todo.title,
                    status: todo.status,
                    note: todo.note,
                })
                .collect(),
            todo_status,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin::test_support::ctx;

    #[tokio::test]
    async fn todo_happy_path_returns_rendered_list() {
        let result = TodoTool
            .execute(
                ctx(),
                serde_json::json!({
                    "todos": [
                        {"title": "Write auth client", "status": "done"},
                        {"title": "Add retry logic", "status": "in_progress", "note": "exploring backoff libs"},
                        {"title": "Write tests", "status": "pending"}
                    ]
                }),
            )
            .await
            .unwrap();
        assert_eq!(result.tool_name, "todo");
        assert!(result.error.is_none());
        // The output carries a readable summary.
        assert!(result.output.contains("1 done"));
        assert!(result.output.contains("1 in progress"));
        assert!(result.output.contains("1 pending"));
        assert!(result.output.contains("[x] Write auth client"));
        assert!(result.output.contains("[~] Add retry logic"));
        // The data carries the structured list for the runner to persist.
        let data = result.data.unwrap();
        let todos = data.get("todos").unwrap();
        assert_eq!(todos.as_array().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn todo_rejects_invalid_status() {
        let err = TodoTool
            .execute(
                ctx(),
                serde_json::json!({
                    "todos": [{"title": "bad", "status": "finished"}]
                }),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("invalid status 'finished'"));
    }

    #[tokio::test]
    async fn todo_rejects_empty_title() {
        let err = TodoTool
            .execute(
                ctx(),
                serde_json::json!({
                    "todos": [{"title": "  ", "status": "pending"}]
                }),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("empty title"));
    }

    #[tokio::test]
    async fn todo_rejects_too_many_items() {
        let todos: Vec<_> = (0..31)
            .map(|i| serde_json::json!({"title": format!("item {i}"), "status": "pending"}))
            .collect();
        let err = TodoTool
            .execute(ctx(), serde_json::json!({"todos": todos}))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("too many items"));
    }

    /// Models trained on the `update_plan` vocabulary send `completed`. The
    /// alias is unambiguous — there is no partial "completed" — so rejecting
    /// it costs a turn to teach a spelling the tool already knows.
    #[tokio::test]
    async fn todo_accepts_completed_as_a_done_alias() {
        let result = TodoTool
            .execute(
                ctx(),
                serde_json::json!({"todos": [{"title": "ship it", "status": "completed"}]}),
            )
            .await
            .unwrap();
        assert!(result.output.contains("[x] ship it"), "{}", result.output);
        let data = result.data.unwrap();
        let items = data.get("todos").unwrap().as_array().unwrap();
        assert_eq!(items[0].get("status").unwrap().as_str().unwrap(), "done");
    }

    /// A serde message (`missing field \`title\``) names neither the tool nor
    /// the action; the model paid a turn to learn nothing it could act on.
    #[tokio::test]
    async fn todo_missing_title_names_the_field_and_the_fix() {
        let err = TodoTool
            .execute(ctx(), serde_json::json!({"todos": [{"status": "pending"}]}))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("missing required field `title`"),
            "the refusal names the field: {err}"
        );
        assert!(
            !err.contains("missing field `title` "),
            "no raw serde text reaches the model: {err}"
        );
        assert!(err.contains("schema"), "the refusal names the fix: {err}");
    }

    /// A non-schema JSON failure (a string where the list belongs) must read as
    /// a params problem too, never as "Serialization error".
    #[tokio::test]
    async fn todo_wrong_type_reads_as_invalid_params() {
        let err = TodoTool
            .execute(ctx(), serde_json::json!({"todos": "all of them"}))
            .await
            .unwrap_err()
            .to_string();
        assert!(!err.contains("Serialization"), "{err}");
        assert!(err.contains("todo:"), "the refusal names the tool: {err}");
        assert!(err.contains("schema"), "the refusal names the fix: {err}");
    }

    #[tokio::test]
    async fn todo_status_defaults_to_pending() {
        // If the model omits status, it should default to pending, not error.
        let result = TodoTool
            .execute(
                ctx(),
                serde_json::json!({"todos": [{"title": "no status given"}]}),
            )
            .await
            .unwrap();
        let data = result.data.unwrap();
        let items = data.get("todos").unwrap().as_array().unwrap();
        assert_eq!(items[0].get("status").unwrap().as_str().unwrap(), "pending");
    }
}
