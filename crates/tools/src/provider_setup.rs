//! `provider_setup` — register a model server that runs on this machine.
//!
//! An agent's file tools are closed against the operator's credential state
//! (the config dir, `secrets.json`, the gateway token), so a model profile
//! cannot be created by editing `config.toml` — and it must not be, because
//! config writes are operator territory. This tool is the sanctioned carve-out
//! for the one case that needs no credential at all: a local inference server.
//!
//! The boundary is enforced twice on purpose. [`shared::local_provider`]
//! validates that the endpoint is loopback and carries no credentials, and the
//! broker (the runtime impl) validates it again before persisting — a tool-side
//! bug can never widen what reaches the provider table. There is no key field
//! anywhere in this schema: cloud providers and their keys stay operator-only,
//! through Settings → Providers.
//!
//! Reads (`discover`, `list`) are free. `add` is a mutation: approval-gated as
//! an external mutation under `prompt`/`workspace`, refused in plan mode, and
//! serialized by the runner's mutation boundary.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use shared::error::{Error, Result};
use shared::types::ToolResult;

use crate::{enforce_external_mutation_approval, Tool, ToolContext, ToolSchema};

/// One loopback inference server that answered a model-list probe.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalRuntime {
    /// Catalog label (`"Ollama"`), or `None` for a server on a port the catalog
    /// does not know.
    pub label: Option<String>,
    /// The endpoint that answered, normalized.
    pub base_url: String,
    /// Model ids the server reports, as plain ids — a probe result is a menu,
    /// not a catalog.
    pub models: Vec<String>,
}

/// One registered provider profile the agent may reason about.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalProfile {
    pub id: String,
    /// The operator's name for the profile; empty when the runtime labels it
    /// from the model instead.
    pub display_name: String,
    pub base_url: String,
    pub model: String,
    pub provider_type: String,
    /// An archived profile stays resolvable but is never offered, so the tool
    /// reports it rather than hiding it.
    pub archived: bool,
    /// Whether the profile names the operator's default model.
    pub is_default: bool,
}

/// A validated request to register one local profile. `base_url` is what
/// [`shared::local_provider::validate_loopback_base_url`] returned, and no
/// credential field exists by design.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalProfileRequest {
    /// Profile id. Empty means "derive one from the endpoint and model" — the
    /// broker owns that derivation so every caller generates the same id.
    #[serde(default)]
    pub id: String,
    /// Operator-facing display name; empty lets the runtime label the profile
    /// from its model.
    #[serde(default)]
    pub display_name: String,
    pub base_url: String,
    pub model: String,
    /// Explicit context window, when the operator knows better than the
    /// endpoint's `/v1/models` metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window_tokens: Option<usize>,
}

/// The seam between the tool and the runtime: probe, list, and register local
/// profiles. Defined here so `crates/agent` stays a leaf; the impl lives in
/// `crates/runtime` and delegates to the same provider service the gateway's
/// `/api/v1/provider-config` routes use, so the chat surface and the operator's
/// Providers screen cannot drift on what a saved profile is.
#[async_trait]
pub trait ProviderSetupBroker: Send + Sync + std::fmt::Debug {
    /// Probe the catalogued loopback endpoints for a model list.
    async fn discover(&self) -> Result<Vec<LocalRuntime>>;

    /// Every registered profile — local and remote — as the setup flow needs
    /// to see it (id, endpoint, model, archived, default).
    async fn list_profiles(&self) -> Result<Vec<LocalProfile>>;

    /// Persist a loopback profile and reload the live config so it is usable
    /// in this session without a restart.
    async fn add_local_profile(&self, request: LocalProfileRequest) -> Result<LocalProfile>;
}

/// Where the tool finds its broker. The runtime installs a [`BrokerSource::Slot`]
/// because it builds the generation (which registers this tool) before the
/// runtime handle the broker needs exists; `fixed` is the direct form tests and
/// embedded harnesses use.
#[derive(Debug)]
enum BrokerSource {
    Fixed(std::sync::Arc<dyn ProviderSetupBroker>),
    Slot(std::sync::Arc<std::sync::OnceLock<std::sync::Arc<dyn ProviderSetupBroker>>>),
}

/// `provider_setup` — discover, list, or add a local model server.
#[derive(Debug)]
pub struct ProviderSetupTool {
    broker: Option<BrokerSource>,
}

impl ProviderSetupTool {
    pub fn new(broker: Option<std::sync::Arc<dyn ProviderSetupBroker>>) -> Self {
        Self {
            broker: broker.map(BrokerSource::Fixed),
        }
    }

    /// Build from the runtime's broker slot. The tool resolves it per call, so
    /// a generation built before the runtime finished starting still works.
    pub fn from_slot(
        slot: std::sync::Arc<std::sync::OnceLock<std::sync::Arc<dyn ProviderSetupBroker>>>,
    ) -> Self {
        Self {
            broker: Some(BrokerSource::Slot(slot)),
        }
    }

    fn broker(&self) -> Result<std::sync::Arc<dyn ProviderSetupBroker>> {
        match &self.broker {
            Some(BrokerSource::Fixed(broker)) => Ok(std::sync::Arc::clone(broker)),
            Some(BrokerSource::Slot(slot)) => slot.get().cloned().ok_or_else(|| {
                Error::Config(
                    "provider_setup is unavailable right now — the runtime has not \
                     finished starting its provider service"
                        .to_string(),
                )
            }),
            None => Err(Error::Config(
                "provider_setup is unavailable in this process — no live runtime wired a \
                 provider service for this run"
                    .to_string(),
            )),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ProviderSetupOp {
    /// Probe the known local endpoints.
    Discover,
    /// List registered profiles.
    List,
    /// Register a loopback profile.
    Add,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderSetupRequest {
    op: ProviderSetupOp,
    #[serde(default)]
    id: String,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    base_url: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    context_window_tokens: Option<usize>,
}

#[async_trait]
impl Tool for ProviderSetupTool {
    fn name(&self) -> &str {
        "provider_setup"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            "Set up a language model server that runs on this machine (LM Studio, \
             Ollama, llama.cpp, vLLM, or any other OpenAI-compatible endpoint on \
             loopback). Operations: `discover` probes the usual local ports and \
             reports each server's models; `list` shows the registered profiles; \
             `add` registers a loopback endpoint + model as a provider profile and \
             makes it live immediately. This tool is the only way an agent may \
             register a provider: agent file tools are closed against the operator's \
             config directory, and this path accepts loopback endpoints only, never \
             an API key. A remote/cloud provider and its key are added by the \
             operator in Settings → Providers.",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "op": {
                        "type": "string",
                        "enum": ["discover", "list", "add"],
                        "description": "discover = probe local servers; list = registered \
                                        profiles; add = register a loopback profile."
                    },
                    "id": {
                        "type": "string",
                        "description": "Profile id for `add` (lowercase, dashes). Omit to \
                                        derive one from the endpoint and model."
                    },
                    "display_name": {
                        "type": "string",
                        "description": "Operator-facing name for `add`; omit to let the \
                                        runtime label the profile from its model."
                    },
                    "base_url": {
                        "type": "string",
                        "description": "Loopback base URL for `add`, e.g. \
                                        http://127.0.0.1:11434/v1. Defaults to LM Studio's \
                                        http://127.0.0.1:1234/v1."
                    },
                    "model": {
                        "type": "string",
                        "description": "Model id for `add`, as the server reports it on \
                                        /v1/models (see `discover`)."
                    },
                    "context_window_tokens": {
                        "type": "integer",
                        "description": "Context window for `add` when the endpoint does not \
                                        report one. Omit to use the model catalog or the \
                                        configured default."
                    }
                },
                "required": ["op"],
                "additionalProperties": false
            }),
        )
        .with_short_description(
            "Discover, list, or register a local (loopback) model server as a provider profile.",
        )
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let request: ProviderSetupRequest = serde_json::from_value(params)
            .map_err(|error| Error::Config(format!("invalid provider_setup arguments: {error}")))?;
        let broker = self.broker()?;
        let output = match request.op {
            ProviderSetupOp::Discover => render_discovery(&broker.discover().await?),
            ProviderSetupOp::List => render_profiles(
                &broker.list_profiles().await?,
                &ctx.config.multi_agent.default_agent,
            ),
            ProviderSetupOp::Add => {
                if ctx.plan_mode {
                    return Err(Error::Config(
                        "provider_setup cannot register a profile in plan mode — the plan \
                         phase is read-only. Finish the plan, then run it."
                            .to_string(),
                    ));
                }
                let model = request.model.trim().to_string();
                if model.is_empty() {
                    return Err(Error::Config(
                        "`add` needs a model id — run op \"discover\" first to see what the \
                         local server reports."
                            .to_string(),
                    ));
                }
                let base_url = shared::local_provider::validate_loopback_base_url(
                    if request.base_url.trim().is_empty() {
                        shared::local_provider::DEFAULT_LOCAL_ENDPOINT
                    } else {
                        request.base_url.as_str()
                    },
                )?;
                let id = request.id.trim().to_string();
                enforce_external_mutation_approval(
                    &ctx,
                    self.name(),
                    &format!(
                        "register local model profile {} → {base_url} (model {model}), \
                         no API key",
                        if id.is_empty() {
                            format!("for '{model}'")
                        } else {
                            format!("'{id}'")
                        }
                    ),
                )
                .await?;
                let profile = broker
                    .add_local_profile(LocalProfileRequest {
                        id,
                        display_name: request.display_name.trim().to_string(),
                        base_url,
                        model,
                        context_window_tokens: request.context_window_tokens,
                    })
                    .await?;
                let mut lines = vec![
                    format!(
                        "Registered profile '{}' — model {} at {}",
                        profile.id, profile.model, profile.base_url
                    ),
                    "It is live now: it appears in the model picker, and a new thread can \
                     pin it. The operator keeps control of the default model."
                        .to_string(),
                ];
                if let Some(label) = shared::local_provider::known_local_label(&profile.base_url) {
                    lines.insert(1, format!("Server: {label}"));
                }
                lines.join("\n")
            }
        };
        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output,
            error: None,
            data: None,
        })
    }

    fn is_mutation(&self) -> bool {
        // Conservative: the tool can register a profile, so a batch containing
        // it must not run beside another mutation.
        true
    }
}

/// Render a discovery probe. Empty means no local server answered — said
/// plainly, with the ports that were tried, because "nothing was found" and
/// "the tool broke" must never read alike.
fn render_discovery(runtimes: &[LocalRuntime]) -> String {
    if runtimes.is_empty() {
        let ports = shared::local_provider::KNOWN_LOCAL_ENDPOINTS
            .iter()
            .map(|(label, url)| format!("{label} ({url})"))
            .collect::<Vec<_>>()
            .join(", ");
        return format!(
            "No local inference server answered. Probed: {ports}. Start one, then run \
             `discover` again."
        );
    }
    let mut lines = vec![format!("{} local server(s) answering:", runtimes.len())];
    for runtime in runtimes {
        let label = runtime.label.as_deref().unwrap_or("local server");
        lines.push(format!("- {label} — {}", runtime.base_url));
        if runtime.models.is_empty() {
            lines.push("  (reachable, but it reports no models yet)".to_string());
            continue;
        }
        let shown = runtime.models.iter().take(12).collect::<Vec<_>>();
        lines.push(format!(
            "  models: {}",
            shown
                .iter()
                .map(|model| model.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
        if runtime.models.len() > shown.len() {
            lines.push(format!(
                "  … and {} more",
                runtime.models.len() - shown.len()
            ));
        }
    }
    lines.push(
        "Register one with op \"add\" (base_url + model). Only loopback endpoints are \
         accepted."
            .to_string(),
    );
    lines.join("\n")
}

/// Render the registered profile list, flagging the default and any archived
/// profile so the model does not propose re-registering a retired one.
fn render_profiles(profiles: &[LocalProfile], default_agent: &Option<String>) -> String {
    if profiles.is_empty() {
        return "No provider profiles are registered yet.".to_string();
    }
    let mut lines = vec![format!("{} provider profile(s):", profiles.len())];
    for profile in profiles {
        let mut notes = Vec::new();
        if default_agent.as_deref() == Some(profile.id.as_str()) {
            notes.push("default");
        }
        if profile.archived {
            notes.push("archived");
        }
        let suffix = if notes.is_empty() {
            String::new()
        } else {
            format!(" [{}]", notes.join(", "))
        };
        lines.push(format!(
            "- {} — {} at {} ({}){suffix}",
            profile.id, profile.model, profile.base_url, profile.provider_type
        ));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use config::ApprovalPolicy;
    use std::sync::Mutex;

    #[derive(Debug)]
    struct RecordingBroker {
        added: Mutex<Vec<LocalProfileRequest>>,
        profiles: Vec<LocalProfile>,
        runtimes: Vec<LocalRuntime>,
    }

    impl RecordingBroker {
        fn new() -> std::sync::Arc<Self> {
            std::sync::Arc::new(Self {
                added: Mutex::new(Vec::new()),
                profiles: Vec::new(),
                runtimes: Vec::new(),
            })
        }
    }

    #[async_trait]
    impl ProviderSetupBroker for RecordingBroker {
        async fn discover(&self) -> Result<Vec<LocalRuntime>> {
            Ok(self.runtimes.clone())
        }

        async fn list_profiles(&self) -> Result<Vec<LocalProfile>> {
            Ok(self.profiles.clone())
        }

        async fn add_local_profile(&self, request: LocalProfileRequest) -> Result<LocalProfile> {
            self.added.lock().unwrap().push(request.clone());
            Ok(LocalProfile {
                id: request.id,
                display_name: request.display_name,
                base_url: request.base_url,
                model: request.model,
                provider_type: "local".to_string(),
                archived: false,
                is_default: false,
            })
        }
    }

    fn ctx(workspace: &std::path::Path, policy: ApprovalPolicy) -> ToolContext {
        ToolContext {
            session_id: "session".to_string(),
            user_id: None,
            channel: "test".to_string(),
            workspace: workspace.to_path_buf(),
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
            approval_policy_override: Some(policy),
            sandbox_mode_override: None,
            additional_workspaces: Vec::new(),
            context_window: None,
            context_pressure: shared::compaction::ContextPressure::Normal,
            plan_mode: false,
            process_jobs: None,
        }
    }

    fn add_params(base_url: &str, model: &str) -> serde_json::Value {
        serde_json::json!({"op": "add", "base_url": base_url, "model": model})
    }

    #[tokio::test]
    async fn add_registers_a_loopback_profile_without_a_key() {
        let dir = tempfile::tempdir().unwrap();
        let broker = RecordingBroker::new();
        let tool = ProviderSetupTool::new(Some(broker.clone()));
        let result = tool
            .execute(
                ctx(dir.path(), ApprovalPolicy::Unattended),
                add_params("http://127.0.0.1:11434/v1", "qwen2.5-coder:14b"),
            )
            .await
            .unwrap();
        assert!(
            result.output.contains("Registered profile"),
            "{}",
            result.output
        );
        let added = broker.added.lock().unwrap();
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].base_url, "http://127.0.0.1:11434/v1");
        assert_eq!(added[0].model, "qwen2.5-coder:14b");
    }

    #[tokio::test]
    async fn a_remote_endpoint_never_reaches_the_broker() {
        let dir = tempfile::tempdir().unwrap();
        let broker = RecordingBroker::new();
        let tool = ProviderSetupTool::new(Some(broker.clone()));
        let error = tool
            .execute(
                ctx(dir.path(), ApprovalPolicy::Unattended),
                add_params("https://api.openai.com/v1", "gpt-5"),
            )
            .await
            .expect_err("a cloud endpoint is operator-only");
        assert!(error.to_string().contains("not this machine"), "{error}");
        assert!(broker.added.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn add_defaults_to_the_lm_studio_endpoint() {
        let dir = tempfile::tempdir().unwrap();
        let broker = RecordingBroker::new();
        let tool = ProviderSetupTool::new(Some(broker.clone()));
        tool.execute(
            ctx(dir.path(), ApprovalPolicy::Unattended),
            serde_json::json!({"op": "add", "model": "local-model"}),
        )
        .await
        .unwrap();
        let added = broker.added.lock().unwrap();
        assert_eq!(
            added[0].base_url,
            shared::local_provider::DEFAULT_LOCAL_ENDPOINT
        );
    }

    #[tokio::test]
    async fn add_needs_a_model_and_refuses_plan_mode() {
        let dir = tempfile::tempdir().unwrap();
        let broker = RecordingBroker::new();
        let tool = ProviderSetupTool::new(Some(broker.clone()));
        let missing_model = tool
            .execute(
                ctx(dir.path(), ApprovalPolicy::Unattended),
                add_params("http://127.0.0.1:11434/v1", "   "),
            )
            .await
            .expect_err("a profile without a model would be unusable");
        assert!(
            missing_model.to_string().contains("model id"),
            "{missing_model}"
        );

        let mut plan = ctx(dir.path(), ApprovalPolicy::Unattended);
        plan.plan_mode = true;
        let denied = tool
            .execute(plan, add_params("http://127.0.0.1:11434/v1", "m"))
            .await
            .expect_err("plan mode is read-only");
        assert!(denied.to_string().contains("plan mode"), "{denied}");
        assert!(broker.added.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn add_pauses_for_approval_under_prompt_policy() {
        // No broker wired: a prompt-policy mutation must fail rather than
        // silently registering a profile the operator never saw.
        let dir = tempfile::tempdir().unwrap();
        let broker = RecordingBroker::new();
        let tool = ProviderSetupTool::new(Some(broker.clone()));
        let error = tool
            .execute(
                ctx(dir.path(), ApprovalPolicy::Prompt),
                add_params("http://127.0.0.1:11434/v1", "m"),
            )
            .await
            .expect_err("prompt policy needs an approval");
        assert!(!error.to_string().is_empty());
        assert!(broker.added.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn discover_names_the_probed_ports_when_nothing_answers() {
        let dir = tempfile::tempdir().unwrap();
        let broker = RecordingBroker::new();
        let tool = ProviderSetupTool::new(Some(broker));
        let result = tool
            .execute(
                ctx(dir.path(), ApprovalPolicy::Unattended),
                serde_json::json!({"op": "discover"}),
            )
            .await
            .unwrap();
        assert!(result.output.contains("Ollama"), "{}", result.output);
        assert!(result.output.contains("11434"), "{}", result.output);
    }

    #[tokio::test]
    async fn discover_lists_models_per_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let broker = RecordingBroker::new();
        let with_models = std::sync::Arc::new(RecordingBroker {
            added: Mutex::new(Vec::new()),
            profiles: Vec::new(),
            runtimes: vec![LocalRuntime {
                label: Some("Ollama".to_string()),
                base_url: "http://127.0.0.1:11434/v1".to_string(),
                models: vec!["llama3".to_string(), "qwen2.5-coder:14b".to_string()],
            }],
        });
        let tool = ProviderSetupTool::new(Some(with_models));
        let result = tool
            .execute(
                ctx(dir.path(), ApprovalPolicy::Unattended),
                serde_json::json!({"op": "discover"}),
            )
            .await
            .unwrap();
        assert!(result.output.contains("Ollama"), "{}", result.output);
        assert!(result.output.contains("qwen2.5-coder"), "{}", result.output);
        drop(broker);
    }

    #[tokio::test]
    async fn list_flags_the_default_and_archived_profiles() {
        let dir = tempfile::tempdir().unwrap();
        let broker = std::sync::Arc::new(RecordingBroker {
            added: Mutex::new(Vec::new()),
            profiles: vec![
                LocalProfile {
                    id: "local".to_string(),
                    display_name: "Local".to_string(),
                    base_url: "http://127.0.0.1:1234/v1".to_string(),
                    model: "qwen".to_string(),
                    provider_type: "local".to_string(),
                    archived: false,
                    is_default: true,
                },
                LocalProfile {
                    id: "retired".to_string(),
                    display_name: String::new(),
                    base_url: "https://api.example.com/v1".to_string(),
                    model: "old".to_string(),
                    provider_type: "cloud".to_string(),
                    archived: true,
                    is_default: false,
                },
            ],
            runtimes: Vec::new(),
        });
        let tool = ProviderSetupTool::new(Some(broker));
        let result = tool
            .execute(
                ctx(dir.path(), ApprovalPolicy::Unattended),
                serde_json::json!({"op": "list"}),
            )
            .await
            .unwrap();
        assert!(
            result.output.contains("2 provider profile(s)"),
            "{}",
            result.output
        );
        assert!(result.output.contains("[archived]"), "{}", result.output);
    }

    #[tokio::test]
    async fn an_unwired_broker_is_a_clear_error_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ProviderSetupTool::new(None);
        let error = tool
            .execute(
                ctx(dir.path(), ApprovalPolicy::Unattended),
                serde_json::json!({"op": "list"}),
            )
            .await
            .expect_err("no runtime wired a provider service");
        assert!(error.to_string().contains("unavailable"), "{error}");
    }

    #[test]
    fn the_schema_carries_no_credential_field() {
        let schema = ProviderSetupTool::new(None).schema();
        let properties = schema.parameters["properties"].as_object().unwrap();
        assert!(!properties.contains_key("api_key"));
        assert!(!properties.contains_key("api_key_ref"));
        assert_eq!(schema.name, "provider_setup");
    }
}
