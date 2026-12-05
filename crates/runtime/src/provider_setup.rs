//! The runtime half of `provider_setup`: probe loopback inference servers,
//! project the registered profiles, and register one.
//!
//! This is the carve-out that lets an agent set up a local model at all. An
//! agent's file tools are closed against the operator's credential state, so
//! the only sanctioned way to change provider state is the same service the
//! operator's Providers screen uses — this broker holds that service and the
//! runtime handle needed to reload, and it accepts loopback endpoints with no
//! credential ever.
//!
//! A registration prepares its runtime generation before inserting the SQLite
//! row, then publishes the generation without rewriting the boot config.

use std::sync::{Arc, Weak};

use async_trait::async_trait;
use llm_providers::{
    AgentBehaviorConfig, AgentConfig, AgentRole, ApiMode, AuthMode, ProviderConfig, ProviderType,
};
use shared::error::{Error, Result};
use tools::provider_setup::{LocalProfile, LocalProfileRequest, LocalRuntime, ProviderSetupBroker};

use crate::facade::{activate_generation, prepare_generation, RuntimeInner};

/// Seconds a single local endpoint probe may take before it is reported as
/// absent. Local inference servers answer `/v1/models` from memory; a server
/// that needs longer than this is not running.
const PROBE_TIMEOUT_SECONDS: u64 = 2;

/// Longest derived profile id. Ids are map keys in the provider table and land
/// in URLs, so they stay short and slug-shaped.
const MAX_PROFILE_ID: usize = 48;

/// The live-runtime broker behind the `provider_setup` tool.
pub(crate) struct Broker {
    /// Weak on purpose: the broker is held by the runtime (the generation's
    /// tool catalog), so a strong handle would close a reference cycle and
    /// leak the whole runtime.
    inner: Weak<RuntimeInner>,
}

impl std::fmt::Debug for Broker {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("ProviderSetupBroker").finish()
    }
}

impl Broker {
    pub(crate) fn for_runtime(inner: &Arc<RuntimeInner>) -> Arc<dyn ProviderSetupBroker> {
        Arc::new(Self {
            inner: Arc::downgrade(inner),
        })
    }

    fn runtime(&self) -> Result<Arc<RuntimeInner>> {
        self.inner.upgrade().ok_or_else(|| {
            Error::Config("the runtime is shutting down; provider setup is unavailable".to_string())
        })
    }
}

#[async_trait]
impl ProviderSetupBroker for Broker {
    async fn discover(&self) -> Result<Vec<LocalRuntime>> {
        let mut probes = Vec::new();
        for (label, base_url) in shared::local_provider::KNOWN_LOCAL_ENDPOINTS {
            let (label, base_url) = (*label, *base_url);
            probes.push(tokio::spawn(async move {
                let catalog =
                    llm_providers::fetch_loopback_model_catalog(base_url, PROBE_TIMEOUT_SECONDS)
                        .await
                        .ok()?;
                Some(LocalRuntime {
                    label: Some(label.to_string()),
                    base_url: base_url.to_string(),
                    models: catalog.into_iter().map(|entry| entry.id).collect(),
                })
            }));
        }
        let mut runtimes = Vec::new();
        for probe in probes {
            // A server that is not running is the normal case, not an error:
            // the probe reports what *is* there, and the tool names the ports
            // it tried when nothing answers.
            if let Ok(Some(runtime)) = probe.await {
                runtimes.push(runtime);
            }
        }
        Ok(runtimes)
    }

    async fn list_profiles(&self) -> Result<Vec<LocalProfile>> {
        let config = self.runtime()?.generation.load_full().config.clone();
        let default_agent = config.multi_agent.default_agent.clone();
        let mut profiles = config
            .multi_agent
            .agents
            .iter()
            .map(|(id, agent)| {
                let resolved = agent.resolve_provider(&config.multi_agent.connections);
                let (base_url, model, provider_type) = match resolved {
                    Ok(provider) => (
                        provider.base_url,
                        provider.model,
                        provider.provider_type.unwrap_or(ProviderType::Cloud),
                    ),
                    // A profile whose connection is missing is a config error
                    // `validate()` refuses at load; report the raw fields rather
                    // than dropping the row from the list.
                    Err(_) => (
                        agent.provider.base_url.clone(),
                        agent.provider.model.clone(),
                        agent.provider.provider_type.unwrap_or(ProviderType::Cloud),
                    ),
                };
                LocalProfile {
                    id: id.clone(),
                    display_name: agent.name.clone(),
                    base_url,
                    model,
                    provider_type: provider_type_str(provider_type).to_string(),
                    archived: agent.archived,
                    is_default: default_agent.as_deref() == Some(id.as_str()),
                }
            })
            .collect::<Vec<_>>();
        profiles.sort_by(|left, right| left.id.cmp(&right.id));
        Ok(profiles)
    }

    async fn add_local_profile(&self, request: LocalProfileRequest) -> Result<LocalProfile> {
        let inner = self.runtime()?;
        // Validate again even though the tool already did: the broker is the
        // last stop before a provider row exists, and it must not depend on a
        // caller having run the check.
        let base_url = shared::local_provider::validate_loopback_base_url(&request.base_url)?;
        let model = request.model.trim();
        if model.is_empty() {
            return Err(Error::Config(
                "A local profile needs a model id the server actually serves".to_string(),
            ));
        }

        if request
            .context_window_tokens
            .is_some_and(|n| i64::try_from(n).is_err())
        {
            return Err(Error::Config(
                "context_window_tokens is too large to store".into(),
            ));
        }
        if request.context_window_tokens == Some(0) {
            return Err(Error::Config(
                "context_window_tokens must be greater than zero".into(),
            ));
        }
        let catalog = llm_providers::fetch_loopback_model_catalog(&base_url, PROBE_TIMEOUT_SECONDS)
            .await
            .map_err(|error| {
                Error::Config(format!("Could not verify the local model catalog: {error}"))
            })?;
        if !catalog.iter().any(|entry| entry.id == model) {
            return Err(Error::Config(format!(
                "The local server does not report model '{model}'"
            )));
        }
        let _guard = inner.reload_lock.lock().await;
        let current = inner.generation.load_full();
        let mut config = (*current.config).clone();
        let id = resolve_profile_id(&config, &request.id, model)?;
        let agent = local_profile_agent(&request, &id, &base_url, model);
        config.multi_agent.agents.insert(id.clone(), agent.clone());
        let candidate = prepare_generation(&inner, current.id + 1, config).await?;
        let ordinal = inner.services.providers().profile_ordinal(&id).await?;
        crate::provider_config::insert_profile(&id, &agent, ordinal, &inner.store).await?;
        let is_default = candidate.config.multi_agent.default_agent.as_deref() == Some(id.as_str());
        activate_generation(&inner, candidate);
        Ok(LocalProfile {
            id,
            display_name: agent.name,
            base_url,
            model: model.to_string(),
            provider_type: provider_type_str(ProviderType::Local).to_string(),
            archived: false,
            is_default,
        })
    }
}

/// The profile id to persist: the caller's when it is a legal id and unused,
/// otherwise a slug derived from the model.
fn resolve_profile_id(config: &config::Config, requested: &str, model: &str) -> Result<String> {
    let requested = requested.trim();
    if !requested.is_empty() {
        validate_profile_id(requested)?;
        if config.multi_agent.agents.contains_key(requested) {
            return Err(Error::Config(format!(
                "A provider profile '{requested}' already exists. This tool never \
                 overwrites one — pass a different id, or edit that profile in \
                 Settings → Providers."
            )));
        }
        return Ok(requested.to_string());
    }
    let base = format!("local-{}", slug(model));
    if !config.multi_agent.agents.contains_key(&base) {
        return Ok(base);
    }
    // A second profile for the same model (two servers, one model name) gets a
    // numeric suffix rather than overwriting the first.
    for suffix in 2..1000 {
        let candidate = format!("{base}-{suffix}");
        if !config.multi_agent.agents.contains_key(&candidate) {
            return Ok(candidate);
        }
    }
    Err(Error::Config(format!(
        "too many profiles named after model '{model}' — pass an explicit id"
    )))
}

/// Reject an id that could not round-trip through a URL path or a TOML key.
fn validate_profile_id(id: &str) -> Result<()> {
    let legal = !id.is_empty()
        && id.len() <= MAX_PROFILE_ID
        && id
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'));
    if legal {
        return Ok(());
    }
    Err(Error::Config(format!(
        "'{id}' is not a usable profile id — use letters, digits, dashes or \
         underscores (at most {MAX_PROFILE_ID} characters), or omit `id` to derive one"
    )))
}

/// Lower-case, dash-separated form of a model id: `Qwen2.5-Coder:14B` becomes
/// `qwen2-5-coder-14b`, so it is legal as a profile id.
fn slug(model: &str) -> String {
    let mut slug = String::new();
    for character in model.chars() {
        if character.is_ascii_alphanumeric() {
            slug.push(character.to_ascii_lowercase());
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    slug.truncate(MAX_PROFILE_ID.saturating_sub("local-".len() + "-999".len()));
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "model".to_string()
    } else {
        slug
    }
}

/// A fresh loopback profile: the same defaults the operator's provider form
/// seeds (temperature 1.0, chat-completions wire, no key), pointed at the
/// endpoint and model the operator asked for.
fn local_profile_agent(
    request: &LocalProfileRequest,
    id: &str,
    base_url: &str,
    model: &str,
) -> AgentConfig {
    let display_name = request.display_name.trim();
    let derived = llm_providers::derived_agent_name(model);
    let behavior = AgentBehaviorConfig {
        context_window_tokens: request.context_window_tokens,
        ..Default::default()
    };
    AgentConfig {
        name: if !display_name.is_empty() {
            display_name.to_string()
        } else if derived.is_empty() {
            id.to_string()
        } else {
            derived
        },
        name_is_custom: !display_name.is_empty(),
        archived: false,
        provider: ProviderConfig {
            base_url: base_url.to_string(),
            api_key_ref: None,
            model: model.to_string(),
            temperature: 1.0,
            reasoning_effort: None,
            thinking_style: None,
            timeout_seconds: 60,
            max_retries: 3,
            provider_type: Some(ProviderType::Local),
            recover_leaked_tool_calls: false,
            api_mode: ApiMode::ChatCompletions,
            auth_mode: AuthMode::ApiKey,
            experimental_text_tool_protocol: false,
            vision: false,
            fallback_providers: Vec::new(),
            request_options: std::collections::BTreeMap::new(),
            headers: std::collections::BTreeMap::new(),
            stream_output_char_cap: None,
            stream_stall_seconds: None,
            secret_configured: false,
        },
        behavior,
        role: AgentRole::Big,
        connection: None,
    }
}

fn provider_type_str(provider_type: ProviderType) -> &'static str {
    match provider_type {
        ProviderType::Local => "local",
        ProviderType::Cloud => "cloud",
        ProviderType::Hybrid => "hybrid",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_produces_a_legal_profile_id() {
        assert_eq!(slug("Qwen2.5-Coder:14B"), "qwen2-5-coder-14b");
        assert_eq!(slug("llama3"), "llama3");
        assert_eq!(slug("///"), "model");
        assert!(slug(&"x".repeat(200)).len() <= MAX_PROFILE_ID - "local-".len());
    }

    #[test]
    fn an_id_that_could_not_round_trip_is_refused() {
        for id in [
            "has space",
            "path/segment",
            "..",
            "",
            "emoji🙂",
            &"y".repeat(64),
        ] {
            assert!(validate_profile_id(id).is_err(), "{id} must be refused");
        }
        assert!(validate_profile_id("local-qwen_2-5").is_ok());
    }

    #[test]
    fn a_fresh_local_profile_carries_no_credential_and_the_loopback_endpoint() {
        let request = LocalProfileRequest {
            id: String::new(),
            display_name: "  Qwen  ".to_string(),
            base_url: "http://127.0.0.1:11434/v1".to_string(),
            model: "qwen2.5-coder:14b".to_string(),
            context_window_tokens: Some(32_768),
        };
        let agent = local_profile_agent(&request, "local-qwen", &request.base_url, &request.model);
        assert!(agent.provider.api_key_ref.is_none());
        assert!(!agent.provider.secret_configured);
        assert_eq!(agent.provider.provider_type, Some(ProviderType::Local));
        assert_eq!(agent.provider.base_url, "http://127.0.0.1:11434/v1");
        assert_eq!(agent.provider.model, "qwen2.5-coder:14b");
        assert_eq!(agent.name, "Qwen");
        assert!(agent.name_is_custom);
        assert_eq!(agent.behavior.context_window_tokens, Some(32_768));
    }

    #[test]
    fn the_derived_id_avoids_overwriting_an_existing_profile() {
        let mut config = config::Config::default();
        let agent = local_profile_agent(
            &LocalProfileRequest {
                id: String::new(),
                display_name: String::new(),
                base_url: shared::local_provider::DEFAULT_LOCAL_ENDPOINT.to_string(),
                model: "llama3".to_string(),
                context_window_tokens: None,
            },
            "local-llama3",
            shared::local_provider::DEFAULT_LOCAL_ENDPOINT,
            "llama3",
        );
        config
            .multi_agent
            .agents
            .insert("local-llama3".to_string(), agent.clone());
        assert_eq!(
            resolve_profile_id(&config, "", "llama3").unwrap(),
            "local-llama3-2"
        );
        let refused = resolve_profile_id(&config, "local-llama3", "llama3")
            .expect_err("an existing id is never overwritten");
        assert!(refused.to_string().contains("already exists"), "{refused}");
    }

    async fn live_runtime() -> (tempfile::TempDir, crate::OxAgentRuntime) {
        let workspace = tempfile::tempdir().unwrap();
        let mut config = config::Config::default();
        config.agent.workspace = workspace.path().to_path_buf();
        config.agent.memory_path = std::path::PathBuf::from("memory.db");
        let path = workspace.path().join("config.toml");
        config.save_to_path(&path).unwrap();
        let runtime = crate::RuntimeBuilder::new(config)
            .await
            .unwrap()
            .with_config_path(path)
            .build()
            .await
            .unwrap();
        (workspace, runtime)
    }

    async fn fake_catalog() -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(socket.read_u8().await.unwrap());
            }
            assert!(request.starts_with(b"GET /v1/models "));
            let body = r#"{"data":[{"id":"Qwen2.5-Coder:14B"}]}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
        });
        (base, server)
    }

    #[tokio::test]
    async fn a_registered_local_profile_is_persisted_and_live_without_a_restart() {
        let (workspace, runtime) = live_runtime().await;
        let path = workspace.path().join("config.toml");
        let before_bytes = std::fs::read(&path).unwrap();
        let before = runtime.generation();
        assert!(before.tools.get("provider_setup").is_some());
        assert!(!before
            .config
            .multi_agent
            .agents
            .contains_key("local-qwen2-5-coder-14b"));

        let (base_url, server) = fake_catalog().await;
        let broker = Broker::for_runtime(runtime.inner_handle());
        let profile = broker
            .add_local_profile(LocalProfileRequest {
                id: String::new(),
                display_name: String::new(),
                base_url: base_url.clone(),
                model: "Qwen2.5-Coder:14B".to_string(),
                context_window_tokens: None,
            })
            .await
            .unwrap();
        assert_eq!(profile.id, "local-qwen2-5-coder-14b");

        // The registration reloads: this session sees the profile in the live
        // generation, not only after a restart.
        let after = runtime.generation();
        assert!(after.id > before.id, "the registration built a generation");
        let stored = after
            .config
            .multi_agent
            .agents
            .get(&profile.id)
            .expect("the profile is live");
        assert_eq!(stored.provider.model, "Qwen2.5-Coder:14B");
        assert_eq!(stored.provider.base_url, base_url);
        server.await.unwrap();
        assert!(stored.provider.api_key_ref.is_none());
        assert!(!stored.provider.secret_configured);
        assert_eq!(before_bytes, std::fs::read(&path).unwrap());
        let rebooted = crate::RuntimeBuilder::new(config::Config::load_from_path(&path).unwrap())
            .await
            .unwrap()
            .build()
            .await
            .unwrap();
        assert!(rebooted
            .generation()
            .config
            .multi_agent
            .agents
            .contains_key(&profile.id));
        // The provider service the operator surfaces read follows the reload too.
        assert!(runtime
            .providers()
            .config()
            .multi_agent
            .agents
            .contains_key(&profile.id));
    }

    #[tokio::test]
    async fn invalid_registration_leaves_storage_and_generation_unchanged() {
        let (_workspace, runtime) = live_runtime().await;
        let before = runtime.generation().id;
        let count = runtime.store().count_provider_profiles().await.unwrap();
        let result = Broker::for_runtime(runtime.inner_handle())
            .add_local_profile(LocalProfileRequest {
                id: "invalid-window".into(),
                display_name: String::new(),
                base_url: shared::local_provider::DEFAULT_LOCAL_ENDPOINT.into(),
                model: "test-model".into(),
                context_window_tokens: Some(0),
            })
            .await;
        assert!(result.is_err());
        assert_eq!(runtime.generation().id, before);
        assert_eq!(
            runtime.store().count_provider_profiles().await.unwrap(),
            count
        );
    }

    #[tokio::test]
    async fn a_remote_endpoint_is_refused_and_reloads_nothing() {
        let (_workspace, runtime) = live_runtime().await;
        let before = runtime.generation().id;
        let broker = Broker::for_runtime(runtime.inner_handle());
        let error = broker
            .add_local_profile(LocalProfileRequest {
                id: "cloud".to_string(),
                display_name: String::new(),
                base_url: "https://api.openai.com/v1".to_string(),
                model: "gpt-5".to_string(),
                context_window_tokens: None,
            })
            .await
            .expect_err("a cloud endpoint is operator-only");
        assert!(error.to_string().contains("not this machine"), "{error}");
        assert!(runtime.generation().id == before, "nothing was reloaded");
        assert!(!runtime
            .generation()
            .config
            .multi_agent
            .agents
            .contains_key("cloud"));
    }
}
