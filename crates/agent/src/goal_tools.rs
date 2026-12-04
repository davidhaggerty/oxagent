//! Goal-read tool.
//!
//! `goal_read` lets the model inspect its own session goal: the objective,
//! lifecycle status, budget usage, continuation iteration, and the latest
//! completion-verifier verdict. Pure read — the goal stays operator-owned
//! (writes flow only through `/goal`, the REST routes, and the desktop chip),
//! so this is one tool with no write sibling.

use async_trait::async_trait;
use serde_json::json;
use shared::error::Result;
use shared::types::ToolResult;
use std::sync::Arc;
use tools::{Tool, ToolContext, ToolSchema};

/// `goal_read` — read-only. The session goal's full state: objective,
/// status, usage, iteration, latest verification.
#[derive(Debug)]
pub struct GoalReadTool {
    store: Arc<memory::Store>,
}

impl GoalReadTool {
    pub fn new(store: Arc<memory::Store>) -> Self {
        Self { store }
    }
}

#[async_trait]
impl Tool for GoalReadTool {
    fn name(&self) -> &str {
        "goal_read"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            "Read the current session goal: its objective, lifecycle status (active / paused / budget_limited / complete), token budget usage, continuation iteration, and the latest completion verification. Use it to re-align with the pinned objective or to check what the verifier still expects before claiming the goal is done.",
            json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        )
        .with_short_description("Read the session goal's objective, status, budget usage, and latest verification.")
    }

    async fn execute(&self, ctx: ToolContext, _params: serde_json::Value) -> Result<ToolResult> {
        let session_id = ctx.session_id.clone();
        let goal = self.store.session_goal(&session_id).await?;
        let Some(goal) = goal else {
            return Ok(ToolResult {
                tool_name: self.name().to_string(),
                output:
                    "No goal is set for this session — the operator pins one with `/goal <text>`."
                        .to_string(),
                error: None,
                data: None,
            });
        };
        let verification = self.store.latest_goal_verification(&session_id).await?;

        let mut lines = vec![
            format!("Objective: {}", goal.objective),
            format!(
                "Status: {} · iteration {} · {} · {}",
                goal.status.as_str(),
                goal.iteration,
                match goal.token_budget {
                    Some(budget) if budget > 0 =>
                        format!("budget {}/{} tokens", goal.tokens_used, budget),
                    _ => format!("{} tokens used (no budget)", goal.tokens_used),
                },
                format!(
                    "{} consecutive failed continuation(s)",
                    goal.consecutive_failures
                ),
            ),
        ];
        if let Some(title) = goal.title.as_deref().filter(|t| !t.trim().is_empty()) {
            lines.insert(1, format!("Title: {title}"));
        }
        match verification {
            Some(v) => lines.push(format!(
                "Latest verification (iteration {}): {} — {}{}",
                v.iteration,
                if v.passed { "PASSED" } else { "FAILED" },
                v.reason,
                v.next_action
                    .as_deref()
                    .map(|next| format!(" (next: {next})"))
                    .unwrap_or_default(),
            )),
            None => lines.push("Latest verification: none yet.".to_string()),
        }
        lines.push(
            "The goal is operator-owned: you cannot pause, clear, or replace it — finish the \
             work or report what still blocks it."
                .to_string(),
        );
        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output: lines.join("\n"),
            error: None,
            data: serde_json::to_value(&goal).ok(),
        })
    }
}

/// Factory for the goal-read tool. Registered by the runtime facade when
/// `[goal] enabled` is on (the default); `tools.disabled` (the scoped-child
/// allowlist path) also holds it out.
pub fn goal_tools(store: Arc<memory::Store>) -> Vec<Arc<dyn Tool>> {
    vec![Arc::new(GoalReadTool::new(store))]
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::goal::{GoalStatus, SessionGoal};

    fn tool_context(session_id: &str) -> ToolContext {
        ToolContext {
            session_id: session_id.to_string(),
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

    async fn seeded_store() -> Arc<memory::Store> {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(memory::Store::from(
            memory::Memory::load_persistent(dir.path().join("goal.db"))
                .await
                .unwrap(),
        ));
        store
            .create_session("s1".to_string(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        store
    }

    fn goal(session_id: &str, status: GoalStatus) -> SessionGoal {
        let now = chrono::Utc::now();
        SessionGoal {
            session_id: session_id.to_string(),
            objective: "Ship the login fix and prove it with the suite".into(),
            title: None,
            status,
            token_budget: Some(50_000),
            tokens_used: 12_400,
            time_used_seconds: 120,
            iteration: 3,
            last_run_id: None,
            last_run_status: None,
            last_accounted_run_id: None,
            consecutive_failures: 0,
            consecutive_verifier_failures: 0,
            consecutive_verdict_rejects: 0,
            consecutive_window_cycles: 0,
            paused_reason: None,
            paused_detail: None,
            paused_at: None,
            iteration_ceiling: None,
            resume_count: 0,
            auto_resume_count: 0,
            created_at: now,
            updated_at: now,
        }
    }

    #[tokio::test]
    async fn reads_goal_state_with_budget_and_verification() {
        let store = seeded_store().await;
        let mut row = goal("s1", GoalStatus::Active);
        store.save_session_goal(&row).await.unwrap();
        row.iteration = 4;
        row.updated_at = chrono::Utc::now();
        store.save_session_goal(&row).await.unwrap();
        store
            .record_goal_verification(&shared::goal::SessionGoalVerification {
                id: uuid::Uuid::new_v4().to_string(),
                session_id: "s1".into(),
                iteration: 3,
                run_id: Some("run-1".into()),
                passed: false,
                reason: "the login test suite never ran".into(),
                next_action: Some("run `uv run pytest tests/` and fix failures".into()),
                source: shared::goal::GoalVerificationSource::Verifier,
                created_at: chrono::Utc::now(),
            })
            .await
            .unwrap();

        let tool = GoalReadTool::new(store);
        let result = tool.execute(tool_context("s1"), json!({})).await.unwrap();
        assert!(
            result.output.contains("Objective: Ship the login fix"),
            "{}",
            result.output
        );
        assert!(
            result.output.contains("Status: active · iteration 4"),
            "{}",
            result.output
        );
        assert!(
            result.output.contains("budget 12400/50000 tokens"),
            "{}",
            result.output
        );
        assert!(
            result
                .output
                .contains("FAILED — the login test suite never ran"),
            "{}",
            result.output
        );
        assert!(
            result.output.contains("next: run `uv run pytest tests/`"),
            "{}",
            result.output
        );
    }

    #[tokio::test]
    async fn no_goal_replies_without_error() {
        let store = seeded_store().await;
        let tool = GoalReadTool::new(store);
        let result = tool.execute(tool_context("s1"), json!({})).await.unwrap();
        assert!(
            result.output.contains("No goal is set"),
            "{}",
            result.output
        );
        assert!(result.error.is_none());
    }
}
