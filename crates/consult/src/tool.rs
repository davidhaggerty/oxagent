//! `consult` — the single tool a Small Brain calls to reach up to the Big
//! Brain for guidance mid-turn.
//!
//! The tool reads `ctx.consult_broker` and returns a clear error when it is
//! `None` (consult not wired for this run — e.g. the operator disabled it, or
//! no Big Brain is configured). The broker owns profile selection, tool
//! scoping, and the iteration cap; the model only supplies the question (and
//! optional context). The tool result is a compact digest of the
//! [`ConsultResult`] — the Big Brain's final answer first, then changed files
//! and a bounded execution trace — with the full result carried on the
//! structured `data` payload.

use async_trait::async_trait;
use serde::Deserialize;
use shared::consult::{ConsultRequest, ConsultSession};
use shared::error::{Error, Result};
use shared::types::ToolResult;
use tools::{Tool, ToolContext, ToolSchema};

/// Resolve the effective approval policy for the consult's child session, as a
/// lowercase string the broker matches on. Mirrors the `effective_approval_policy`
/// helper in `crates/tools/src/builtin/mod.rs`: prefer the per-session override
/// (`ctx.approval_policy_override`), else fall back to the global config policy.
/// The string lands directly in `ConsultSession.approval_policy`, which the
/// broker parses back into the enum — keeping the wire shape a plain string so
/// `shared::consult` doesn't need to depend on `config`.
fn effective_approval_policy(ctx: &ToolContext) -> &'static str {
    let policy = ctx
        .approval_policy_override
        .unwrap_or(ctx.config.security.approval_policy);
    match policy {
        config::ApprovalPolicy::Prompt => "prompt",
        config::ApprovalPolicy::Workspace => "workspace",
        config::ApprovalPolicy::Unattended => "unattended",
    }
}

/// Argument payload for `consult`. The Small Brain model fills this in per its
/// schema; we deserialize it back out before calling the broker.
#[derive(Debug, Deserialize)]
struct ConsultArgs {
    /// The focused question to put to the Big Brain.
    question: String,
    /// Optional context: prior attempts, relevant paths, constraints. Anything
    /// that helps the Big Brain answer without redoing the Small Brain's work.
    #[serde(default)]
    context: Option<String>,
    /// Optional target: which Big Brain profile to ask. The broker validates
    /// the call-time value against the configured Bigs; unset = the
    /// operator's default (`[consult] big_brain_profile`).
    #[serde(default)]
    target: Option<String>,
}

/// `consult` — ask the Big Brain a focused question about this task when you
/// are stuck, uncertain, or facing a decision beyond your scope. Returns the
/// Big Brain's answer and its full reasoning trajectory. The host scopes the
/// tools and iteration cap; the question is yours, and the target (if any)
/// must name a configured Big Brain.
#[derive(Debug, Default)]
pub struct ConsultTool {
    /// Configured Big-Brain profile ids this session can reach, name-sorted
    /// (host-resolved at registration). Rendered into the schema's `target`
    /// description so the model picks deliberately; the broker still
    /// validates the call-time value against the live set.
    reachable_bigs: Vec<String>,
}

#[async_trait]
impl Tool for ConsultTool {
    fn name(&self) -> &str {
        "consult"
    }

    fn schema(&self) -> ToolSchema {
        // The reachable-Bigs enumeration rides the `target` property (not the
        // static prompt asset) so a fleet change at registration time is
        // visible to the model without re-shipping the whole description.
        let target_description = if self.reachable_bigs.is_empty() {
            "Optional: which Big Brain profile to ask. Leave unset to reach the              operator's configured default."
                .to_string()
        } else {
            format!(
                "Optional: which Big Brain profile to ask — reachable Bigs: {}.                  Leave unset to reach the operator's configured default.",
                self.reachable_bigs.join(", ")
            )
        };
        ToolSchema::new(
            self.name(),
            include_str!("../../../prompts/consult-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "question": {
                        "type": "string"
                    },
                    "context": {
                        "type": "string"
                    },
                    "target": {
                        "type": "string",
                        "description": target_description
                    }
                },
                "required": ["question"]
            }),
        )
        .with_short_description("Ask the Big Brain for guidance mid-turn.")
    }

    fn is_mutation(&self) -> bool {
        // The tool call itself does not touch the Small Brain's workspace. If
        // the Big Brain writes via its own `workspace_patch` during the
        // consult, that's the Big Brain's turn — gated by the Big Brain's own
        // approval policy inside its scoped config, not by this tool.
        false
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let broker = ctx.consult_broker.as_ref().ok_or_else(|| {
            Error::Tool(
                "consult is not available: this run was not armed with a Big Brain to reach up \
                 to. Either no Big Brain is configured, or the operator disabled [consult]."
                    .to_string(),
            )
        })?;
        let args: ConsultArgs = serde_json::from_value(params)?;
        let question = args.question.trim();
        if question.is_empty() {
            return Err(Error::Tool(
                "consult: 'question' must be a non-empty string".to_string(),
            ));
        }
        let request = ConsultRequest {
            question: question.to_string(),
            // Drop empty-string context to None so the broker sees a clean
            // Option, matching the wire shape's skip_serializing_if.
            context: args
                .context
                .map(|c| c.trim().to_string())
                .filter(|c| !c.is_empty()),
            target_profile: args
                .target
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty()),
        };
        // Derive the per-call session context from the ToolContext. The broker
        // needs the parent session id (to inherit the project root) and the
        // effective approval policy (so the Big Brain respects the same policy
        // the Small Brain is running under). Everything else is fixed at wiring.
        let session = ConsultSession {
            parent_session_id: ctx.session_id.clone(),
            parent_run_id: ctx.run_id.clone(),
            approval_policy: effective_approval_policy(&ctx).to_string(),
            // The active OxLoop run id, so the broker can key its per-turn
            // consult ledger. None outside OxLoop (direct tool-exec tests) —
            // the broker then skips budget enforcement.
            run_id: ctx.run_id.clone(),
        };
        let result = broker.consult(session, request).await?;
        let error = result.error.clone();
        // The model-facing output is a compact digest (answer first, changed
        // files, bounded execution trace) — NOT the pretty-printed JSON, whose
        // syntax burned a third of the parent's wire-view budget and left the
        // answer's visibility to serialization order. The full result (whole
        // trajectory) rides the structured `data` payload so it stays
        // recoverable; a plain-text budget footer is appended when present so
        // the Small Brain reads its remaining reach-ups without parsing
        // anything — the closed-loop signal that lets it conserve its budget.
        let mut output = shared::consult::render_consult_digest(&result);
        if let Some(budget) = &result.budget {
            output.push_str(&format!(
                "\n\n[consult budget: {used}/{max} used this turn, {remaining} remaining]",
                used = budget.used,
                max = budget.max,
                remaining = budget.remaining,
            ));
        }
        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output,
            error,
            data: serde_json::to_value(&result).ok(),
        })
    }
}

/// Factory for the consult tool. `reachable_bigs` are the configured
/// Big-Brain profile ids (name-sorted; the caller resolves them at
/// generation build) enumerated in the schema so the model can pick a
/// `target` deliberately. The runtime adds this tool to the immutable
/// generation catalog; the active per-run broker arrives through
/// `RunBindings::consult`.
pub fn consult_tools(reachable_bigs: Vec<String>) -> Vec<std::sync::Arc<dyn Tool>> {
    vec![std::sync::Arc::new(ConsultTool { reachable_bigs }) as std::sync::Arc<dyn Tool>]
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use shared::consult::{
        ConsultBudget, ConsultRequest, ConsultResult, ConsultSession, ConsultStatus,
    };
    use shared::error::Error;
    use std::sync::Arc;
    use tools::ConsultBroker;

    /// A stub broker that records its last call and returns a canned result.
    /// Used to exercise the tool's happy path without a real agent pool.
    #[derive(Debug, Default)]
    struct StubBroker {
        last_question: std::sync::Mutex<Option<String>>,
        last_target: std::sync::Mutex<Option<String>>,
        fail: bool,
    }

    #[async_trait]
    impl ConsultBroker for StubBroker {
        async fn consult(
            &self,
            _session: ConsultSession,
            request: ConsultRequest,
        ) -> Result<ConsultResult> {
            if self.fail {
                return Err(Error::Agent("stub failure".to_string()));
            }
            *self.last_question.lock().unwrap() = Some(request.question.clone());
            *self.last_target.lock().unwrap() = request.target_profile.clone();
            Ok(ConsultResult {
                session_id: "consult-session".to_string(),
                profile: "big-brain".to_string(),
                status: ConsultStatus::Completed,
                final_response: Some(format!("Answer to: {}", request.question)),
                final_reasoning: None,
                error: None,
                changed_files: Vec::new(),
                steps: Vec::new(),
                prompt_tokens: 10,
                completion_tokens: 5,
                total_tokens: 15,
                budget: None,
                workspace_note: None,
            })
        }

        fn turn_budget(&self, _run_id: &str) -> Option<shared::consult::ConsultBudget> {
            None
        }
    }

    fn ctx_with_broker(broker: Arc<dyn ConsultBroker>) -> ToolContext {
        ToolContext {
            session_id: "small-brain-session".to_string(),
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
            consult_broker: Some(broker),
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

    fn ctx_without_broker() -> ToolContext {
        ToolContext {
            session_id: "small-brain-session".to_string(),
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

    #[test]
    fn consult_is_not_a_mutation() {
        assert!(!ConsultTool::default().is_mutation());
    }

    #[tokio::test]
    async fn consult_errors_without_broker() {
        let err = ConsultTool::default()
            .execute(
                ctx_without_broker(),
                serde_json::json!({"question": "help?"}),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("not available"));
    }

    #[tokio::test]
    async fn consult_errors_on_empty_question() {
        let broker = Arc::new(StubBroker::default());
        let err = ConsultTool::default()
            .execute(
                ctx_with_broker(broker),
                serde_json::json!({"question": "  "}),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("non-empty"));
    }

    #[tokio::test]
    async fn consult_target_passes_through_and_empty_target_means_default() {
        // P1: the tool exposes `target` (which Big Brain to ask) and the
        // value must reach the broker verbatim; a blank target is dropped to
        // None so the broker resolves the operator's default.
        let broker = Arc::new(StubBroker::default());
        ConsultTool::default()
            .execute(
                ctx_with_broker(broker.clone()),
                serde_json::json!({"question": "which layout?", "target": " kimi-big "}),
            )
            .await
            .unwrap();
        assert_eq!(
            broker.last_target.lock().unwrap().as_deref(),
            Some("kimi-big")
        );

        let broker = Arc::new(StubBroker::default());
        ConsultTool::default()
            .execute(
                ctx_with_broker(broker.clone()),
                serde_json::json!({"question": "which layout?", "target": "   "}),
            )
            .await
            .unwrap();
        assert!(broker.last_target.lock().unwrap().is_none());

        let broker = Arc::new(StubBroker::default());
        ConsultTool::default()
            .execute(
                ctx_with_broker(broker.clone()),
                serde_json::json!({"question": "which layout?"}),
            )
            .await
            .unwrap();
        assert!(broker.last_target.lock().unwrap().is_none());
    }

    #[test]
    fn consult_schema_enumerates_reachable_bigs() {
        // The `target` description carries the host-resolved Big list so the
        // model picks deliberately; with no Bigs configured the description
        // degrades to the default-only wording.
        let tool = ConsultTool {
            reachable_bigs: vec!["big-a".to_string(), "big-b".to_string()],
        };
        let schema = tool.schema();
        let target = schema.parameters["properties"]["target"]["description"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(target.contains("big-a"), "{target}");
        assert!(target.contains("big-b"), "{target}");
        let bare_schema = ConsultTool::default().schema();
        let bare = bare_schema.parameters["properties"]["target"]["description"]
            .as_str()
            .unwrap();
        assert!(!bare.contains("big-a"), "{bare}");
    }

    #[tokio::test]
    async fn consult_happy_path_forwards_question_and_returns_result() {
        let broker: Arc<dyn ConsultBroker> = Arc::new(StubBroker::default());
        let ctx = ctx_with_broker(Arc::clone(&broker));
        let result = ConsultTool::default()
            .execute(
                ctx,
                serde_json::json!({
                    "question": "How should I structure the retry loop?",
                    "context": "exponential backoff spins on 429"
                }),
            )
            .await
            .unwrap();
        assert_eq!(result.tool_name, "consult");
        assert!(result.error.is_none());
        // The digest names the profile, the terminal status, and carries the
        // answer — which echoes the question, proving the broker received it.
        assert!(result.output.contains("big-brain"));
        assert!(result.output.contains("completed"));
        assert!(result
            .output
            .contains("How should I structure the retry loop?"));
        // The digest is model-facing plain text, not pretty JSON — and the
        // full structured result rides `data` for programmatic recovery.
        assert!(!result.output.trim_start().starts_with('{'));
        let data = result.data.expect("full result on data");
        assert_eq!(data.get("profile"), Some(&serde_json::json!("big-brain")));
        assert_eq!(data.get("total_tokens"), Some(&serde_json::json!(15)));
    }

    #[tokio::test]
    async fn concurrent_consults_use_their_run_brokers() {
        let first = Arc::new(StubBroker::default());
        let second = Arc::new(StubBroker::default());
        let first_ctx = ctx_with_broker(first.clone());
        let second_ctx = ctx_with_broker(second.clone());

        let tool = ConsultTool::default();
        let (first_result, second_result) = tokio::join!(
            tool.execute(
                first_ctx,
                serde_json::json!({"question": "first generation question"}),
            ),
            tool.execute(
                second_ctx,
                serde_json::json!({"question": "second generation question"}),
            ),
        );

        assert!(first_result.is_ok());
        assert!(second_result.is_ok());
        assert_eq!(
            first.last_question.lock().unwrap().as_deref(),
            Some("first generation question")
        );
        assert_eq!(
            second.last_question.lock().unwrap().as_deref(),
            Some("second generation question")
        );
    }

    #[tokio::test]
    async fn consult_propagates_broker_error_as_tool_error() {
        let broker: Arc<dyn ConsultBroker> = Arc::new(StubBroker {
            last_question: std::sync::Mutex::new(None),
            last_target: std::sync::Mutex::new(None),
            fail: true,
        });
        let err = ConsultTool::default()
            .execute(
                ctx_with_broker(broker),
                serde_json::json!({"question": "anything"}),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("stub failure"));
    }

    /// A stub broker that returns a result carrying a per-turn budget, so we can
    /// assert the tool surfaces the remaining-count footer in its output (the
    /// closed-loop signal the Small Brain reads to conserve its reach-ups).
    #[derive(Debug, Default)]
    struct BudgetBroker {
        budget: Option<ConsultBudget>,
    }

    #[async_trait]
    impl ConsultBroker for BudgetBroker {
        async fn consult(
            &self,
            _session: ConsultSession,
            request: ConsultRequest,
        ) -> Result<ConsultResult> {
            Ok(ConsultResult {
                session_id: "consult-session".to_string(),
                profile: "big-brain".to_string(),
                status: ConsultStatus::Completed,
                final_response: Some(format!("Answer to: {}", request.question)),
                final_reasoning: None,
                error: None,
                changed_files: Vec::new(),
                steps: Vec::new(),
                prompt_tokens: 10,
                completion_tokens: 5,
                total_tokens: 15,
                budget: self.budget.clone(),
                workspace_note: None,
            })
        }

        fn turn_budget(&self, _run_id: &str) -> Option<shared::consult::ConsultBudget> {
            self.budget.clone()
        }
    }

    #[tokio::test]
    async fn consult_surfaces_budget_footer_when_present() {
        // When the result carries a budget, the tool appends a plain-text
        // "[consult budget: used/max, N remaining]" footer so the model reads
        // its remaining reach-ups without parsing the JSON result.
        let broker: Arc<dyn ConsultBroker> = Arc::new(BudgetBroker {
            budget: Some(ConsultBudget {
                used: 2,
                max: 5,
                remaining: 3,
            }),
        });
        let result = ConsultTool::default()
            .execute(
                ctx_with_broker(broker),
                serde_json::json!({"question": "next step?"}),
            )
            .await
            .unwrap();
        assert!(
            result
                .output
                .contains("[consult budget: 2/5 used this turn, 3 remaining]"),
            "budget footer must be surfaced: {}",
            result.output
        );
    }

    #[tokio::test]
    async fn consult_omits_budget_footer_when_unlimited() {
        // No budget (unlimited default) → no footer appended. The output is
        // just the serialized result.
        let broker: Arc<dyn ConsultBroker> = Arc::new(BudgetBroker { budget: None });
        let result = ConsultTool::default()
            .execute(
                ctx_with_broker(broker),
                serde_json::json!({"question": "anything"}),
            )
            .await
            .unwrap();
        assert!(
            !result.output.contains("[consult budget"),
            "no footer when budget is None: {}",
            result.output
        );
    }
}
