//! `update_plan` — wire-compatible alias for the `todo` plan tool.
//!
//! Same long-horizon plan surface as `todo` (idempotent full-list replace, the
//! same row limit, persisted via the runner's `data["todos"]` bridge to
//! `oxagent.todos` session metadata so it survives context compaction and is
//! re-injected into the session brief every turn), but accepting the wire shape
//! the ecosystem settled on: `{step, status}` with status values
//! `pending` / `in_progress` / `completed` rather than OxAgent's native
//! `{title, status}` with `pending` / `in_progress` / `done`.
//!
//! The mechanism is [`super::plan_shape`]'s, shared with `todo` so the two
//! cannot drift; this file owns the wire shape, the `completed → done`
//! translation at the tool boundary, and the words. The persisted `TodoItem`
//! shape is unchanged, so existing `oxagent.todos` metadata in live sessions
//! round-trips unchanged and the completion gate, session-brief renderer, and
//! swarm parent→child propagation all keep working without modification.
//!
//! Both tools coexist in the catalog; `update_plan` is the preferred name going
//! forward and `todo` remains for back-compat with prompts and habits. The
//! runner's action-phase / inspection-classification logic recognises both names
//! via `is_plan_tool`.

use super::*;

#[derive(Debug, Deserialize)]
struct UpdatePlanParams {
    plan: Vec<PlanStep>,
}

/// One step in the plan, in the plan-tool wire shape.
#[derive(Debug, Deserialize)]
struct PlanStep {
    /// Imperative description of the step (e.g. "Add retry logic to the auth client").
    step: String,
    /// Defaults to `pending` when omitted (mirrors `todo`'s default).
    #[serde(default = "default_status")]
    status: String,
    /// Optional note for a blocker, file path, or outcome — not part of the
    /// canonical shape, but accepted and persisted for parity with `todo`.
    #[serde(default)]
    note: Option<String>,
}

/// Translate a plan-tool status value to OxAgent's internal status string.
///
/// `completed` → `done` is the one mapping that matters; `pending` and
/// `in_progress` pass through unchanged. Unknown values are rejected by the
/// shared validator after this returns so the model gets a clear error. The
/// input must already be trimmed and lowercased by the caller so this can
/// return a borrow into it.
fn translate_status(lowered: &str) -> &str {
    match lowered {
        "completed" => "done",
        // pending / in_progress are identical across both vocabularies; any
        // unknown value passes through unchanged and is validated/rejected
        // by the caller.
        other => other,
    }
}

/// `update_plan`'s vocabulary: the ecosystem shape names a row `step`, and a
/// finished row `completed`.
const DIALECT: PlanDialect = PlanDialect {
    tool: "update_plan",
    row: "step",
    rows: "steps",
    field: "step",
    status_help: "'pending', 'in_progress', or 'completed'",
    headline: "Updated plan",
    done: "completed",
};

#[derive(Debug, Clone)]
pub(crate) struct UpdatePlanTool;

#[async_trait]
impl Tool for UpdatePlanTool {
    fn name(&self) -> &str {
        "update_plan"
    }

    fn concurrency(&self) -> crate::ToolConcurrency {
        crate::ToolConcurrency::Parallel
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            include_str!("../../../../prompts/update-plan-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "plan": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "step": {
                                    "type": "string",
                                    "description": "Imperative description of one step (e.g. \"Add retry logic\")."
                                },
                                "status": {
                                    "type": "string",
                                    "enum": ["pending", "in_progress", "completed"],
                                    "description": "Defaults to pending. Advance exactly one step to in_progress at a time."
                                },
                                "note": {
                                    "type": "string",
                                    "description": "Optional blocker, file path, or outcome."
                                }
                            },
                            "required": ["step", "status"]
                        }
                    }
                },
                "required": ["plan"],
                "description": "Replace the entire plan each call. Survives context compaction."
            }),
        )
        .with_short_description("Replace the working plan for the run.")
    }

    async fn execute(&self, _ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let params: UpdatePlanParams =
            serde_json::from_value(params).map_err(|e| invalid_params("update_plan", &e))?;
        write_plan(
            &DIALECT,
            params
                .plan
                .into_iter()
                .map(|step| RawPlanRow {
                    text: step.step,
                    status: step.status,
                    note: step.note,
                })
                .collect(),
            translate_status,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin::test_support::ctx;

    #[tokio::test]
    async fn update_plan_translates_completed_to_done() {
        let result = UpdatePlanTool
            .execute(
                ctx(),
                serde_json::json!({
                    "plan": [
                        {"step": "Write auth client", "status": "completed"},
                        {"step": "Add retry logic", "status": "in_progress", "note": "exploring backoff libs"},
                        {"step": "Write tests", "status": "pending"}
                    ]
                }),
            )
            .await
            .unwrap();
        assert_eq!(result.tool_name, "update_plan");
        assert!(result.error.is_none());
        assert!(result.output.contains("1 completed"));
        assert!(result.output.contains("1 in progress"));
        assert!(result.output.contains("1 pending"));
        assert!(result.output.contains("[x] Write auth client"));
        assert!(result.output.contains("[~] Add retry logic"));
        // The structured data must be the internal shape (title/done) so the
        // existing persistence bridge, brief renderer, and completion gate all
        // work unchanged.
        let data = result.data.unwrap();
        let todos = data.get("todos").unwrap().as_array().unwrap();
        assert_eq!(todos.len(), 3);
        assert_eq!(todos[0].get("status").unwrap().as_str().unwrap(), "done");
        assert_eq!(
            todos[0].get("title").unwrap().as_str().unwrap(),
            "Write auth client"
        );
    }

    #[tokio::test]
    async fn update_plan_round_trips_through_todo_metadata() {
        // The whole point: an update_plan call must produce data["todos"] that
        // deserializes into Vec<TodoItem> exactly like a todo call would.
        let result = UpdatePlanTool
            .execute(
                ctx(),
                serde_json::json!({
                    "plan": [{"step": "ship it", "status": "completed"}]
                }),
            )
            .await
            .unwrap();
        let items: Vec<shared::types::TodoItem> =
            serde_json::from_value(result.data.unwrap().get("todos").unwrap().clone()).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "ship it");
        assert_eq!(items[0].status, "done");
    }

    #[tokio::test]
    async fn update_plan_rejects_invalid_status() {
        let err = UpdatePlanTool
            .execute(
                ctx(),
                serde_json::json!({
                    "plan": [{"step": "bad", "status": "finished"}]
                }),
            )
            .await
            .unwrap_err();
        // Error mentions the raw value the model sent, not the translated one.
        assert!(err.to_string().contains("invalid status 'finished'"));
        assert!(err.to_string().contains("'completed'"));
    }

    #[tokio::test]
    async fn update_plan_rejects_empty_step() {
        let err = UpdatePlanTool
            .execute(
                ctx(),
                serde_json::json!({
                    "plan": [{"step": "  ", "status": "pending"}]
                }),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("empty step"));
    }

    #[tokio::test]
    async fn update_plan_rejects_too_many_steps() {
        let plan: Vec<_> = (0..31)
            .map(|i| serde_json::json!({"step": format!("step {i}"), "status": "pending"}))
            .collect();
        let err = UpdatePlanTool
            .execute(ctx(), serde_json::json!({"plan": plan}))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("too many steps"));
    }

    #[tokio::test]
    async fn update_plan_status_defaults_to_pending() {
        let result = UpdatePlanTool
            .execute(
                ctx(),
                serde_json::json!({"plan": [{"step": "no status given"}]}),
            )
            .await
            .unwrap();
        let data = result.data.unwrap();
        let items = data.get("todos").unwrap().as_array().unwrap();
        assert_eq!(items[0].get("status").unwrap().as_str().unwrap(), "pending");
    }

    #[test]
    fn translate_status_maps_completed_only() {
        // Caller is responsible for trim+lowercase; this fn takes pre-lowered input.
        assert_eq!(translate_status("completed"), "done");
        assert_eq!(translate_status("pending"), "pending");
        assert_eq!(translate_status("in_progress"), "in_progress");
        // Unknown passes through unchanged (validated/rejected by caller).
        assert_eq!(translate_status("finished"), "finished");
    }
}
