//! `router_probe` — route messages through the live Brain Router engine.
//!
//! The harness-abilities probe tool: a benchmark cell (or any run wired with a
//! router probe) calls it with a batch of messages and receives the production
//! engine's decisions, one `S`/`B` line per message plus a `ROUTING:` line in
//! the exact format the `router_probe_live_engine` task grades. The model
//! transcribes the engine's decisions faithfully — the construct measured is
//! live-engine agreement with the routing contract, not the model's own
//! judgment (that is the sibling `router_route_correctness` task).
//!
//! The tool reads `ctx.router_probe` and returns a clear error when it is
//! `None` (no live engine wired for this run — `[brain_router]` disabled or no
//! generation-level probe). Read-only: routing never mutates workspace or
//! session state.

use super::*;
use shared::error::{Error, Result};
use shared::types::ToolResult;

/// Argument payload for `router_probe`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RouterProbeArgs {
    /// The messages to route, in the order the caller wants them reported.
    /// Each is classified independently by the live engine.
    messages: Vec<ProbeMessage>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProbeMessage {
    message: String,
    /// Mirrors the attachment signal the production router sees at launch
    /// (attachments → vision-capable brains preferred).
    #[serde(default)]
    has_attachments: bool,
}

const MAX_PROBE_MESSAGES: usize = 20;

/// `router_probe` — ask the live Auto-mode router engine which brain would
/// handle each message. Read-only; returns the engine's decisions.
#[derive(Debug, Default)]
pub struct RouterProbeTool;

#[async_trait]
impl Tool for RouterProbeTool {
    fn name(&self) -> &str {
        "router_probe"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            include_str!("../../prompts/router-probe-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "messages": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 20,
                        "items": {
                            "type": "object",
                            "properties": {
                                "message": { "type": "string" },
                                "has_attachments": { "type": "boolean", "default": false }
                            },
                            "required": ["message"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["messages"],
                "additionalProperties": false
            }),
        )
        .with_short_description("Ask the live router engine which brain handles each message.")
    }

    fn is_mutation(&self) -> bool {
        // Routing is a pure classification — the engine never touches the
        // workspace, session, or any store. Even the prompt engine only makes
        // a provider classification call.
        false
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let broker = ctx.router_probe.as_ref().ok_or_else(|| {
            Error::Tool(
                "router_probe is not available: this run was not armed with a live router \
                 engine. Either [brain_router] is disabled, or the run predates the generation \
                 that wires the probe."
                    .to_string(),
            )
        })?;
        let args: RouterProbeArgs = serde_json::from_value(params)?;
        if args.messages.is_empty() {
            return Err(Error::Tool(
                "router_probe: 'messages' must contain at least one message".to_string(),
            ));
        }
        if args.messages.len() > MAX_PROBE_MESSAGES {
            return Err(Error::Tool(format!(
                "router_probe: at most {MAX_PROBE_MESSAGES} messages per call"
            )));
        }
        for probe in &args.messages {
            if probe.message.trim().is_empty() {
                return Err(Error::Tool(
                    "router_probe: each 'message' must be a non-empty string".to_string(),
                ));
            }
        }

        // Route each message through the live engine, in order. A decision is
        // always produced (the prompt engine degrades to the deterministic
        // fallback), so a broker error here is the engine itself failing.
        let mut decisions = Vec::with_capacity(args.messages.len());
        for probe in &args.messages {
            decisions.push(broker.route(&probe.message, probe.has_attachments).await?);
        }

        let roster = broker.roster();
        let roster_line = roster
            .iter()
            .map(|c| format!("{} ({})", c.name, c.role.as_str()))
            .collect::<Vec<_>>()
            .join(", ");
        let engine = decisions.first().map(|d| d.strategy).unwrap_or("unknown");

        let mut output = format!("router probe (engine: {engine}, roster: [{roster_line}])\n");
        let mut line = String::from("ROUTING: ");
        for (index, decision) in decisions.iter().enumerate() {
            let label = match decision.chosen_role {
                shared::brain_router::BrainRole::Small => "S",
                shared::brain_router::BrainRole::Big => "B",
            };
            output.push_str(&format!(
                "{index}: {label} (agent: {}, strategy: {}, confidence: {:.2}, rationale: {})\n",
                decision.chosen_agent, decision.strategy, decision.confidence, decision.rationale
            ));
            if index > 0 {
                line.push_str(", ");
            }
            line.push_str(label);
        }
        output.push_str(&line);
        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output,
            error: None,
            data: Some(serde_json::json!({
                "engine": engine,
                "decisions": decisions
                    .iter()
                    .map(|d| serde_json::json!({
                        "message_index": 0,
                        "chosen_agent": d.chosen_agent,
                        "chosen_role": d.chosen_role.as_str(),
                        "strategy": d.strategy,
                        "confidence": d.confidence,
                        "rationale": d.rationale,
                    }))
                    .collect::<Vec<_>>(),
            })),
        })
    }
}

/// Factory for the router-probe tool. The runtime adds this tool to the
/// immutable generation catalog when `[brain_router]` is enabled; the active
/// per-run broker arrives through `RunBindings::router_probe`.
pub fn router_probe_tools() -> Vec<std::sync::Arc<dyn Tool>> {
    vec![std::sync::Arc::new(RouterProbeTool) as std::sync::Arc<dyn Tool>]
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::brain_router::{BrainCandidate, BrainRole, RouterDecision, RouterProbeBroker};

    /// A stub broker returning canned decisions, recording what it routed.
    #[derive(Debug)]
    struct StubBroker {
        routed: std::sync::Mutex<Vec<(String, bool)>>,
        roles: Vec<BrainRole>,
    }

    #[async_trait]
    impl RouterProbeBroker for StubBroker {
        async fn route(&self, message: &str, has_attachments: bool) -> Result<RouterDecision> {
            self.routed
                .lock()
                .unwrap()
                .push((message.to_string(), has_attachments));
            let role = self.roles[self.routed.lock().unwrap().len() - 1];
            Ok(RouterDecision {
                chosen_agent: format!("{role:?}Brain"),
                chosen_role: role,
                strategy: "deterministic",
                confidence: 0.9,
                rationale: "test rationale".to_string(),
                router_tokens: None,
                router_latency_ms: 1,
            })
        }

        fn roster(&self) -> Vec<BrainCandidate> {
            vec![
                BrainCandidate {
                    name: "small_brain".to_string(),
                    role: BrainRole::Small,
                    provider_type: shared::brain_router::BrainProviderType::Local,
                    model: "qwen3-1.5b".to_string(),
                    priority: 0,
                    execution_only: false,
                },
                BrainCandidate {
                    name: "big_brain".to_string(),
                    role: BrainRole::Big,
                    provider_type: shared::brain_router::BrainProviderType::Cloud,
                    model: "gpt-4o".to_string(),
                    priority: 0,
                    execution_only: false,
                },
            ]
        }
    }

    fn ctx_with_broker(broker: std::sync::Arc<dyn RouterProbeBroker>) -> ToolContext {
        let mut ctx = bare_ctx();
        ctx.router_probe = Some(broker);
        ctx
    }

    fn ctx_without_broker() -> ToolContext {
        bare_ctx()
    }

    fn bare_ctx() -> ToolContext {
        ToolContext {
            session_id: "probe-test".to_string(),
            user_id: None,
            channel: "test".to_string(),
            workspace: std::path::PathBuf::from("/tmp"),
            config: std::sync::Arc::new(config::Config::default()),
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
    fn router_probe_tools_returns_one_tool() {
        let tools = router_probe_tools();
        let names: Vec<&str> = tools.iter().map(|t| t.name()).collect();
        assert_eq!(names, vec!["router_probe"]);
    }

    #[test]
    fn router_probe_is_not_a_mutation() {
        assert!(!RouterProbeTool.is_mutation());
    }

    #[tokio::test]
    async fn router_probe_errors_without_broker() {
        let err = RouterProbeTool
            .execute(
                ctx_without_broker(),
                serde_json::json!({"messages": [{"message": "hi"}]}),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("not available"));
    }

    #[tokio::test]
    async fn router_probe_errors_on_empty_batch() {
        let broker: std::sync::Arc<dyn RouterProbeBroker> = std::sync::Arc::new(StubBroker {
            routed: std::sync::Mutex::new(Vec::new()),
            roles: Vec::new(),
        });
        let err = RouterProbeTool
            .execute(ctx_with_broker(broker), serde_json::json!({"messages": []}))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("at least one"));
    }

    #[tokio::test]
    async fn router_probe_errors_on_blank_message() {
        let broker: std::sync::Arc<dyn RouterProbeBroker> = std::sync::Arc::new(StubBroker {
            routed: std::sync::Mutex::new(Vec::new()),
            roles: Vec::new(),
        });
        let err = RouterProbeTool
            .execute(
                ctx_with_broker(broker),
                serde_json::json!({"messages": [{"message": "  "}]}),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("non-empty"));
    }

    #[tokio::test]
    async fn router_probe_routes_batch_and_emits_decision_line() {
        let stub: std::sync::Arc<StubBroker> = std::sync::Arc::new(StubBroker {
            routed: std::sync::Mutex::new(Vec::new()),
            roles: vec![
                BrainRole::Small,
                BrainRole::Small,
                BrainRole::Big,
                BrainRole::Big,
                BrainRole::Big,
            ],
        });
        let broker: std::sync::Arc<dyn RouterProbeBroker> = std::sync::Arc::clone(&stub) as _;
        let ctx = ctx_with_broker(broker.clone());
        let result = RouterProbeTool
            .execute(
                ctx,
                serde_json::json!({
                    "messages": [
                        {"message": "what port?"},
                        {"message": "which route group?"},
                        {"message": "find and fix the bug"},
                        {"message": "design a migration path"},
                        {"message": "see the screenshot", "has_attachments": true}
                    ]
                }),
            )
            .await
            .unwrap();
        assert_eq!(result.tool_name, "router_probe");
        assert!(result.error.is_none());
        // The batch is routed in order, attachments forwarded.
        let routed = stub.routed.lock().unwrap().clone();
        assert_eq!(routed.len(), 5);
        assert_eq!(routed[0], ("what port?".to_string(), false));
        assert_eq!(routed[4], ("see the screenshot".to_string(), true));
        // The output carries the exact decision line the task grades.
        assert!(
            result.output.contains("ROUTING: S, S, B, B, B"),
            "{}",
            result.output
        );
        // Transparency: roster and per-message rationale are present.
        assert!(result
            .output
            .contains("roster: [small_brain (small), big_brain (big)]"));
        assert!(result.output.contains("confidence: 0.90"));
        let data = result.data.expect("structured payload");
        assert_eq!(data["decisions"].as_array().map(Vec::len), Some(5));
    }
}
