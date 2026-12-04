//! Model-facing context-management tools.
//!
//! `get_context_remaining`: the agent
//! can read its own live context budget instead of guessing from pressure
//! nudges, and decide to wrap up, compact, or keep going.
//!
//! `compact_context` is the model-side equivalent of the operator's Compact
//! action: it pins a windowed + summarized context checkpoint for the session.
//! It is a stateless marker tool — the runner intercepts
//! `data["compact_context"] == true` on the side channel (sibling to
//! `todo`/`enter_plan_mode`) and performs the compaction itself, because the
//! checkpoint machinery, the LLM summarizer, and the event stream all live in
//! the runner.

use async_trait::async_trait;
use serde_json::json;
use shared::error::Result;
use shared::types::ToolResult;
use std::sync::Arc;
use tools::{Tool, ToolContext, ToolSchema};

/// `get_context_remaining` — read-only. Reports the live context budget as of
/// the last iteration boundary (`ToolContext::context_window`).
#[derive(Debug)]
pub struct GetContextRemainingTool;

#[async_trait]
impl Tool for GetContextRemainingTool {
    fn name(&self) -> &str {
        "get_context_remaining"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            "Report how many tokens remain in the current context window (estimated as of the last iteration). Use this to decide whether to wrap up, compact the history, or keep going.",
            json!({"type": "object", "properties": {}, "additionalProperties": false}),
        )
    }

    async fn execute(&self, ctx: ToolContext, _params: serde_json::Value) -> Result<ToolResult> {
        let Some(status) = ctx.context_window else {
            return Ok(ToolResult {
                tool_name: self.name().to_string(),
                output: "Context-window telemetry is unavailable (no active run).".to_string(),
                error: None,
                data: None,
            });
        };
        let remaining_budget = status
            .budget_tokens
            .saturating_sub(status.scope_estimated_tokens);
        let remaining_window = status
            .model_window_tokens
            .saturating_sub(status.estimated_prompt_tokens);
        // Under `BodyAfterPrefix` scope the marginal body (estimate minus the
        // provider's cached prefix) is what the trigger compares against the
        // budget; report both so the numbers match the trigger's.
        let scope_note = if status.scope_estimated_tokens != status.estimated_prompt_tokens {
            format!(
                " (~{} marginal after the cached prefix)",
                status.scope_estimated_tokens
            )
        } else {
            String::new()
        };
        let output = format!(
            "Context window: ~{} tokens estimated in use{} of a {}-token budget \
             (auto-compaction triggers at {} tokens; the model window is {}). \
             ~{} tokens remain before auto-compaction, ~{} before the hard window.",
            status.estimated_prompt_tokens,
            scope_note,
            status.budget_tokens,
            status.budget_tokens,
            status.model_window_tokens,
            remaining_budget,
            remaining_window,
        );
        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output,
            error: None,
            data: None,
        })
    }
}

/// `compact_context` — model-callable compaction (a destructive reset
/// would drop history without a summary; OxAgent's
/// compact preserves the transcript and summarizes, matching the operator
/// Compact button). Stateless marker: the runner performs the compaction on
/// the side channel.
#[derive(Debug)]
pub struct CompactContextTool;

#[async_trait]
impl Tool for CompactContextTool {
    fn name(&self) -> &str {
        "compact_context"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            "Compress the older conversation history into a summary and keep only the recent window in context. Use when the conversation has grown long or context pressure is high — the model-side equivalent of the operator's Compact action. The older history is summarized (not deleted); it takes effect from the next turn.",
            json!({"type": "object", "properties": {}, "additionalProperties": false}),
        )
    }

    fn is_mutation(&self) -> bool {
        true
    }

    async fn execute(&self, _ctx: ToolContext, _params: serde_json::Value) -> Result<ToolResult> {
        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output: "Compaction requested: the older history will be summarized and windowed, effective from the next turn.".to_string(),
            error: None,
            data: Some(json!({ "compact_context": true })),
        })
    }
}

/// Factory for the model-facing context tools. Registered by the runtime
/// facade when `[agent.loop] context_tools` is enabled (the default).
pub fn context_tools() -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(GetContextRemainingTool),
        Arc::new(CompactContextTool),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx_with_status(status: tools::ContextWindowStatus) -> ToolContext {
        let mut config = config::Config::default();
        config.agent.workspace = std::path::PathBuf::from("/tmp");
        ToolContext {
            session_id: "context-tool-test".to_string(),
            user_id: None,
            channel: "cli".to_string(),
            workspace: std::path::PathBuf::from("/tmp"),
            config: Arc::new(config),
            run_id: None,
            tool_call_id: Some("call-1".to_string()),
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
            context_window: Some(status),
            context_pressure: Default::default(),
            plan_mode: false,
            process_jobs: None,
        }
    }

    #[tokio::test]
    async fn get_context_remaining_reports_marginal_scope() {
        // Under BodyAfterPrefix the trigger compares the marginal body
        // against the budget — the tool must report both counts so its
        // numbers match the trigger's.
        let status = tools::ContextWindowStatus {
            estimated_prompt_tokens: 180_000,
            scope_estimated_tokens: 40_000,
            budget_tokens: 100_000,
            model_window_tokens: 200_000,
        };
        let result = GetContextRemainingTool
            .execute(ctx_with_status(status), serde_json::json!({}))
            .await
            .unwrap();
        assert!(result.error.is_none());
        assert!(
            result
                .output
                .contains("180000 tokens estimated in use (~40000 marginal"),
            "{}",
            result.output
        );
        // Remaining-to-budget is computed against the MARGINAL count.
        assert!(
            result.output.contains("60000 tokens remain"),
            "{}",
            result.output
        );
        // Remaining-to-window stays total-based.
        assert!(
            result.output.contains("20000 before the hard window"),
            "{}",
            result.output
        );

        // Under Total scope (scope == total) no marginal note is rendered.
        let status = tools::ContextWindowStatus {
            estimated_prompt_tokens: 60_000,
            scope_estimated_tokens: 60_000,
            budget_tokens: 100_000,
            model_window_tokens: 200_000,
        };
        let result = GetContextRemainingTool
            .execute(ctx_with_status(status), serde_json::json!({}))
            .await
            .unwrap();
        assert!(
            !result.output.contains("marginal"),
            "Total scope must not render a marginal note: {}",
            result.output
        );
        assert!(
            result.output.contains("40000 tokens remain"),
            "{}",
            result.output
        );
    }
}
