//! `enter_plan_mode` — agent-initiated entry into plan mode.
//!
//! Where the composer "Plan" toggle is operator-driven entry, this tool lets
//! the *model* self-initiate planning for non-trivial work. The agent calls it
//! when it judges a task warrants a plan first; the operator consents via the
//! standard approval floater (auto-granted under `Unattended` — permission
//! passing). On consent the tool returns `data["plan_mode"] = true`, and the
//! OxLoop runner's side-channel block (sibling to the `todo` persistence block)
//! flips the session's `oxagent.plan_mode` metadata + the local `plan_mode`
//! flag, so the next iteration runs under the read-only surface + the
//! plan-mode preamble. The existing exit gate (final answer → approval) then
//! drives the plan → approve → execute flow.
//!
//! Persistence follows the `todo`/`update_plan` pattern: the tool itself has
//! no `Store` handle (`ToolContext` carries none), so it returns a sentinel in
//! `ToolResult.data` and the runner writes the metadata.

use super::*;

#[derive(Debug, Deserialize)]
struct EnterPlanModeParams {
    /// Why the agent wants to enter plan mode. Surfaced in the consent
    /// floater preview so the operator sees the rationale before approving.
    /// Optional but recommended.
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct EnterPlanModeTool;

#[async_trait]
impl Tool for EnterPlanModeTool {
    fn name(&self) -> &str {
        "enter_plan_mode"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            include_str!("../../../../prompts/enter-plan-mode-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "reason": {
                        "type": "string",
                        "description": "Short rationale for why this task warrants planning first."
                    }
                },
                "required": []
            }),
        )
        .with_short_description("Switch to read-only plan mode and present a plan.")
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let params: EnterPlanModeParams =
            serde_json::from_value(params).map_err(|e| invalid_params("enter_plan_mode", &e))?;

        // The consent gate. Auto-granted under Unattended (permission passing);
        // otherwise the approval floater shows. On denial this returns Err,
        // which the runner surfaces as a model-visible tool error so the agent
        // continues without plan mode.
        let reason = params
            .reason
            .map(|r| r.trim().to_string())
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| "Agent requested plan mode".to_string());
        super::enforce_plan_mode_entry_approval(&ctx, &reason).await?;

        // Consent granted. Return the side-channel sentinel the runner reads to
        // flip `oxagent.plan_mode`. The output tells the model what to do next.
        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output: "Plan mode active. Investigate read-only (read, grep, glob, etc.) and present \
                a concrete plan as your final answer for approval before making any changes."
                .to_string(),
            error: None,
            data: Some(serde_json::json!({ "plan_mode": true })),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_context::ToolApprovalBroker;
    use async_trait::async_trait;
    use shared::types::{AgentCommandApproval, AgentCommandApprovalStatus};
    use std::sync::Arc;

    fn ctx_with_policy(policy: config::ApprovalPolicy) -> ToolContext {
        let mut config = config::Config::default();
        config.security.approval_policy = policy;
        ToolContext {
            session_id: "s".to_string(),
            user_id: None,
            channel: "test".to_string(),
            workspace: std::path::PathBuf::from("/tmp"),
            config: Arc::new(config),
            run_id: Some("run-1".to_string()),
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
            context_window: None,
            context_pressure: Default::default(),
            plan_mode: false,
            process_jobs: None,
        }
    }

    fn ctx_with_broker(
        policy: config::ApprovalPolicy,
        status: AgentCommandApprovalStatus,
    ) -> ToolContext {
        #[derive(Debug)]
        struct StubBroker {
            status: AgentCommandApprovalStatus,
        }
        #[async_trait]
        impl ToolApprovalBroker for StubBroker {
            async fn request_command_approval(
                &self,
                mut approval: AgentCommandApproval,
            ) -> shared::error::Result<AgentCommandApproval> {
                approval.status = self.status;
                Ok(approval)
            }
        }
        let mut ctx = ctx_with_policy(policy);
        ctx.approval_broker = Some(Arc::new(StubBroker { status }) as Arc<dyn ToolApprovalBroker>);
        ctx
    }

    #[tokio::test]
    async fn unattended_auto_grants_without_broker() {
        // Under Unattended, entry is auto-granted — no broker needed (permission
        // passing). Returns the plan_mode sentinel.
        let result = EnterPlanModeTool
            .execute(
                ctx_with_policy(config::ApprovalPolicy::Unattended),
                serde_json::json!({}),
            )
            .await
            .unwrap();
        assert_eq!(result.tool_name, "enter_plan_mode");
        assert!(result.error.is_none());
        assert_eq!(
            result.data.as_ref().and_then(|d| d.get("plan_mode")),
            Some(&serde_json::json!(true))
        );
        assert!(result.output.contains("Plan mode active"));
    }

    #[tokio::test]
    async fn prompt_with_approved_broker_enters_plan_mode() {
        // Under Prompt, the broker is consulted; approval → enter plan mode.
        let result = EnterPlanModeTool
            .execute(
                ctx_with_broker(
                    config::ApprovalPolicy::Prompt,
                    AgentCommandApprovalStatus::Approved,
                ),
                serde_json::json!({ "reason": "multi-file refactor" }),
            )
            .await
            .unwrap();
        assert_eq!(
            result.data.as_ref().and_then(|d| d.get("plan_mode")),
            Some(&serde_json::json!(true))
        );
    }

    #[tokio::test]
    async fn prompt_with_denied_broker_errors() {
        // Under Prompt, denial → tool errors, so the agent continues without plan mode.
        let err = EnterPlanModeTool
            .execute(
                ctx_with_broker(
                    config::ApprovalPolicy::Prompt,
                    AgentCommandApprovalStatus::Denied,
                ),
                serde_json::json!({}),
            )
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("denied"),
            "denial should surface as an error: {err}"
        );
    }

    #[tokio::test]
    async fn prompt_without_broker_errors() {
        // Under Prompt with no broker wired (e.g. a non-gateway run), there's no
        // approval surface — the gate errors rather than silently entering.
        let err = EnterPlanModeTool
            .execute(
                ctx_with_policy(config::ApprovalPolicy::Prompt),
                serde_json::json!({}),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("requires approval"));
    }

    #[test]
    fn classification_is_not_mutation_and_not_parallel() {
        let tool = EnterPlanModeTool;
        assert!(
            !tool.is_mutation(),
            "enter_plan_mode is not a workspace mutation"
        );
    }
}
