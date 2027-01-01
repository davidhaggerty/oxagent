//! Shared REST/WebSocket transport state and host-facing execution helpers.

use super::session_title;
use chrono::Utc;
use runtime::agent::AgentPool;
use runtime::agent::{
    selected_agent as selected_agent_from_meta,
    selected_project_root as selected_project_root_from_meta,
};
use shared::error::Result;
use shared::supervisor::{RunKind, RunStatus, RunSupervisor, RunTicket};
use shared::types::MessageAttachment;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::{Mutex as TokioMutex, RwLock};

/// The gateway-side interpretation of [`runtime::SlashDispatch`]. A fourth
/// state beyond handled/not-a-command: `/skill <name> [args]` forwards the
/// loop's own directive instead of echoing a static reply.
pub enum SlashOutcome {
    /// Not a command — run the agent loop with the original message.
    NotACommand,
    /// A recognized command that was handled inline; surface `response` to the
    /// client in place of an agent turn. `receipt` is the runtime's own word on
    /// how that answer belongs in the transcript — recorded and streamed as
    /// chat, or (a goal set) not at all.
    Handled {
        response: String,
        receipt: runtime::SlashReceipt,
    },
    /// A forwarded turn: `message` is what the model runs on, `channel` is the
    /// harness channel its transcript row persists under (a system note), and
    /// `operator_message` is the operator's own text when the forwarded turn is
    /// not their words — the caller persists that as their user row.
    Forward {
        message: String,
        channel: Option<String>,
        operator_message: Option<String>,
    },
}

/// Drop guard over a supervised gateway run's supervisor registration.
///
/// The REST send paths run inline in the axum handler future: a client
/// disconnect (or any task abort) drops that future at an await point and
/// skips the terminal transition+remove — the leaked `Running` registration
/// then made every later `register` for the session fail with "already has an
/// active top-level run" (mapped to 409) with nothing observable to stop
/// . On an armed drop the guard finalizes the registration as
/// `Failed` (`remove` requires terminal) on the runtime; the run id is a
/// fresh uuid per send, so it can never touch a newer run. Idempotent with
/// the normal finalize path: defused before it.
struct SupervisedRunGuard {
    runs: Arc<runtime::HostRunSupervisor>,
    run_id: String,
    armed: bool,
}

impl SupervisedRunGuard {
    fn arm(runtime: &runtime::OxAgentRuntime, run_id: &str) -> Self {
        Self {
            runs: Arc::clone(runtime.runs()),
            run_id: run_id.to_string(),
            armed: true,
        }
    }

    fn defuse(mut self) {
        self.armed = false;
    }
}

impl Drop for SupervisedRunGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let runs = Arc::clone(&self.runs);
        let run_id = self.run_id.clone();
        // The drop may be happening on a dying handler future; the removal
        // must finish on the runtime. If the runtime itself is shutting down,
        // spawn fails and the registry dies with the process anyway.
        // Dropping the join handle detaches the task — fire-and-forget.
        drop(tokio::spawn(async move {
            let _ = runs.transition(&run_id, RunStatus::Failed).await;
            let _ = runs.remove(&run_id).await;
        }));
    }
}

/// Constant-time string equality for secrets. Length is compared first (token
/// length is not secret — gateway tokens are always 64 hex chars); every byte
/// is then folded with XOR, so a wrong key reveals nothing about how many
/// leading bytes it got right. Plain `==` short-circuits on the first
/// differing byte, and that compare runs on every request a network peer
/// sends at the auth gate.
pub(in crate::http) fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

/// Transport state for REST handlers.
///
/// Application state lives behind the one shared runtime. This struct only
/// retains authentication, connection, cache, and workspace resources that
/// belong to the HTTP adapter itself.
#[derive(Clone)]
pub struct TransportState {
    pub config_path: Arc<PathBuf>,
    pub runtime: runtime::OxAgentRuntime,
    pub api_keys: Arc<Vec<String>>,
    /// The token this gateway process booted with: the config's explicit
    /// token, or a freshly generated one when the config sets none. Kept out
    /// of `Config` on purpose — a settings reload replaces the generation,
    /// never the process's auth identity.
    pub gateway_token: Option<String>,
    /// The gateway's outbound event bus (see [`crate::event_bus`]): subscribers
    /// share one pre-serialized payload per event.
    pub event_tx: crate::event_bus::EventBus,
    /// Per-workspace serial locks for the apply-cherry-pick flow, keyed by
    /// canonical workspace path. Held across the clean-tree + expected-head
    /// checks and the cherry-pick so two concurrent `apply_child_artifact`
    /// requests for children of the same parent workspace can't race on a
    /// moving HEAD. See AUDIT_REPORT.md [P2] apply_child_artifact TOCTOU.
    pub workspace_apply_locks: Arc<RwLock<HashMap<PathBuf, Arc<TokioMutex<()>>>>>,
    /// Non-loopback peers that authenticated, for the desktop's pairing modal
    /// (`crate::pairing_activity`) — a paired device is otherwise invisible to
    /// the shell, which only ever sees its own loopback connection.
    pub(crate) pairing_activity: Arc<crate::pairing_activity::PairingActivity>,
    /// The paired-device registry (schema v73): the second credential class.
    /// Device tokens (`oxd_…`) verify here; master/API keys never touch it.
    pub(crate) device_registry: Arc<crate::devices::DeviceRegistry>,
    /// Pending pairing claim codes (6 digits, 10 minutes, single use).
    pub(crate) claim_codes: Arc<crate::devices::ClaimCodes>,
    /// Per-peer throttle on the unauthenticated claim route.
    pub(crate) claim_rate_limiter: Arc<crate::devices::ClaimRateLimiter>,
    /// Per-session viewer presence for the "phone is watching this run"
    /// surface (`crate::view_state`) — gateway memory only, TTL-bounded.
    pub view_state: Arc<crate::view_state::ViewStateRegistry>,
    /// Channel-level sequence + replay ring (`crate::event_bus::BusReplay`)
    /// backing the global `/api/v1/events` surface's cursor replay.
    pub bus_replay: Arc<crate::event_bus::BusReplay>,
    /// The in-flight turn's accumulated text per session
    /// (`crate::live_turn`), folded from the bus so a client that attaches
    /// mid-turn can seed its live bubble instead of waiting for the next
    /// token. Gateway memory only: a restart empties it.
    pub live_turns: Arc<crate::live_turn::LiveTurnRegistry>,
    /// Per-tab canvas artifact tickets (`crate::canvas_tickets`): the
    /// credential an artifact document is loaded with, so a generated page
    /// gets its own origin (and its own CSP) instead of inheriting the app's.
    /// Gateway memory only — a restart invalidates them.
    pub(crate) canvas_tickets: Arc<crate::canvas_tickets::CanvasTickets>,
    /// The web-push sender (`crate::push`): VAPID identity + subscription
    /// delivery for run-terminal / approval-pending notifications.
    pub push: Arc<crate::push::PushService>,
    /// The parked sign-in-with-ChatGPT flow (`crate::http::chatgpt_auth`):
    /// at most one loopback callback listener at a time, replaced on
    /// re-start, its outcome surfaced through the status route.
    pub chatgpt_auth: Arc<crate::http::chatgpt_auth::ChatGptAuthFlows>,
    /// Where benchmark cells' captured artifacts live for this gateway: the
    /// config dir's sibling (`<config dir's parent>/oxagent-artifacts`), derived
    /// from `config_path`'s parent so the reader and the runner agree — and a
    /// test state built on a temp config dir reads a temp artifact root instead
    /// of the operator's. The root is outside the config dir on purpose: the
    /// store is captured model output, not credentials, and the config dir is
    /// masked operator state.
    pub benchmark_artifacts_root: Arc<PathBuf>,
}

impl TransportState {
    pub(crate) fn from_runtime(
        runtime: runtime::OxAgentRuntime,
        config_path: PathBuf,
        api_keys: Vec<String>,
        event_tx: Option<crate::event_bus::EventBus>,
        gateway_token: Option<String>,
    ) -> Self {
        let generation = runtime.generation();
        let config = Arc::clone(&generation.config);
        let mut effective_api_keys = api_keys
            .into_iter()
            .map(|key| key.trim().to_string())
            .filter(|key| !key.is_empty())
            .collect::<Vec<_>>();
        if effective_api_keys.is_empty() {
            // The boot token (explicit config value, or freshly generated
            // when the config sets none) wins; the generation's config token
            // is the fallback so test states seeded through the config still
            // authenticate.
            let seeded = gateway_token
                .as_deref()
                .map(str::trim)
                .filter(|token| !token.is_empty())
                .or_else(|| {
                    config
                        .gateway
                        .auth
                        .token
                        .as_deref()
                        .map(str::trim)
                        .filter(|token| !token.is_empty())
                });
            if let Some(gateway_token) = seeded {
                effective_api_keys.push(gateway_token.to_string());
            }
        }
        effective_api_keys.sort();
        effective_api_keys.dedup();
        let event_tx = event_tx.unwrap_or_else(crate::event_bus::event_bus);
        let device_registry = {
            let registry = crate::devices::DeviceRegistry::new();
            registry.set_durable(runtime.devices().clone());
            Arc::new(registry)
        };
        // The push identity lives beside the boot token in the config dir and
        // must survive restarts — a re-mint would strand every subscription.
        let push_keys = crate::push::VapidKeys::load_or_create(
            config_path
                .parent()
                .unwrap_or_else(|| std::path::Path::new(".")),
        );
        let push = Arc::new(crate::push::PushService::new(
            runtime.push_subscriptions().clone(),
            push_keys,
        ));

        let config_dir = config_path
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."));
        if let Some(legacy) = runtime::benchmarks::artifacts::migrate_legacy_root(config_dir) {
            tracing::warn!(
                legacy = %legacy.display(),
                "benchmark artifacts from an earlier build are still inside the masked config dir"
            );
        }
        let artifacts_root = runtime::benchmarks::artifacts::artifacts_root(config_dir);

        Self {
            config_path: Arc::new(config_path),
            runtime,
            api_keys: Arc::new(effective_api_keys),
            gateway_token,
            event_tx,
            workspace_apply_locks: Arc::new(RwLock::new(HashMap::new())),
            pairing_activity: Arc::new(crate::pairing_activity::PairingActivity::new()),
            device_registry,
            claim_codes: Arc::new(crate::devices::ClaimCodes::new()),
            claim_rate_limiter: Arc::new(crate::devices::ClaimRateLimiter::new()),
            view_state: Arc::new(crate::view_state::ViewStateRegistry::new()),
            bus_replay: Arc::new(crate::event_bus::BusReplay::new(
                crate::event_bus::BUS_REPLAY_CAPACITY,
            )),
            live_turns: Arc::new(crate::live_turn::LiveTurnRegistry::new()),
            canvas_tickets: Arc::new(crate::canvas_tickets::CanvasTickets::new()),
            push,
            chatgpt_auth: Arc::new(crate::http::chatgpt_auth::ChatGptAuthFlows::default()),
            benchmark_artifacts_root: Arc::new(artifacts_root),
        }
    }

    /// The one publish path for gateway bus events: assign the channel
    /// sequence, record channel-level events in the replay ring, and fan out
    /// to live subscribers. Publishers call this instead of touching
    /// `event_tx` directly so the global `/api/v1/events` surface can replay
    /// what they published.
    pub fn publish_bus(&self, message: crate::protocol::GatewayMessage) {
        let seq = self.bus_replay.next_seq();
        let event = std::sync::Arc::new(crate::event_bus::BusEvent::with_seq(message, seq));
        let name = event.event().name.as_str();
        if crate::event_bus::is_channel_event(name) {
            self.bus_replay.record(seq, name, &event.data_json);
        }
        // The live-turn seed folds every per-run activity envelope: token
        // deltas are excluded from the replay ring above (they are a firehose),
        // but they are exactly what a client attaching mid-turn needs
        // (`crate::live_turn`).
        if name == crate::protocol::events::OXLOOP_EVENT {
            self.live_turns.observe_frame(&event.data_json);
        }
        let _ = self.event_tx.send(event);
    }

    /// Return the transport-neutral session service for this state.
    pub fn session_service(&self) -> runtime::SessionService {
        self.runtime.sessions().clone()
    }

    pub fn benchmark_service(&self) -> runtime::BenchmarkService {
        self.runtime.benchmarks().clone()
    }

    /// The provider-config service (profiles + connections read/write).
    pub fn provider_service(&self) -> runtime::ProviderService {
        self.runtime.providers().clone()
    }

    /// The system-prompt catalog service.
    pub(crate) fn prompt_service(&self) -> runtime::PromptService {
        self.runtime.prompts().clone()
    }

    /// The global prompt-draft service (composer draft recall).
    pub fn prompt_draft_service(&self) -> runtime::PromptDraftService {
        self.runtime.prompt_drafts().clone()
    }

    /// The recovery-profile catalog service.
    pub fn recovery_service(&self) -> runtime::RecoveryService {
        self.runtime.recovery().clone()
    }

    pub async fn benchmark_capacity(&self) -> (usize, usize) {
        self.runtime.benchmark_capacity().await
    }

    pub fn analytics_service(&self) -> runtime::AnalyticsService {
        self.runtime.analytics().clone()
    }

    pub fn receipt_service(&self) -> runtime::ReceiptService {
        self.runtime.receipts().clone()
    }

    pub async fn agent_pool(&self) -> Arc<AgentPool> {
        Arc::clone(&self.runtime.generation().agents)
    }

    /// Read the active configuration snapshot from the runtime generation.
    pub fn config_snapshot(&self) -> Result<config::Config> {
        Ok((*self.runtime.generation().config).clone())
    }

    /// Validate and activate a complete configuration through the runtime's
    /// serialized reload transaction.
    pub async fn apply_config(&self, config: config::Config) -> Result<()> {
        self.runtime
            .reload(runtime::ConfigEdit::Replace(config))
            .await
            .map(|_| ())
    }

    pub(crate) fn validate_api_key(&self, key: &str) -> bool {
        self.api_keys
            .iter()
            .any(|candidate| constant_time_eq(candidate, key))
    }

    pub async fn selected_agent_for_session(
        &self,
        session_id: &str,
        requested_agent: Option<&str>,
    ) -> Result<Option<String>> {
        let explicit = requested_agent
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToString::to_string);
        // Clone the metadata out from under the lock so no borrow of the memory
        // guard survives across the agent-pool await below.
        let meta = self
            .session_service()
            .metadata(&session_id.to_string())
            .await;
        let stored = if explicit.is_none() {
            meta.as_ref()
                .and_then(|m| selected_agent_from_meta(Some(m)))
        } else {
            None
        };
        let stored = self.stored_pin_that_still_resolves(stored).await;
        let project_default = self.project_default_for_kind(meta.as_ref()).await;

        // Kind-aware default: a Project session with no explicit or stored agent
        // falls back to the configured project default before the global
        // default. `project_default_for_kind` returns the name only if it names
        // a real profile, so resolve_name never errors on a stale config value.
        let effective = explicit
            .as_deref()
            .or(stored.as_deref())
            .or(project_default.as_deref())
            .map(str::trim)
            .filter(|value| !value.is_empty());

        // A stored pin is rebuilt here when the in-memory cache lost it (a
        // restarted gateway), so a thread keeps its pick across restarts.
        let pool = self.agent_pool().await;
        pool.ensure_pinned_agent(effective).await?;
        pool.resolve_name(effective)
    }

    pub async fn agent_selector_for_session(
        &self,
        session_id: &str,
        requested_agent: Option<&str>,
    ) -> Result<Option<String>> {
        let explicit = requested_agent
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToString::to_string);
        let meta = self
            .session_service()
            .metadata(&session_id.to_string())
            .await;
        let stored = if explicit.is_none() {
            meta.as_ref()
                .and_then(|m| selected_agent_from_meta(Some(m)))
        } else {
            None
        };
        let stored = self.stored_pin_that_still_resolves(stored).await;
        let project_default = self.project_default_for_kind(meta.as_ref()).await;

        let effective = explicit
            .as_deref()
            .or(stored.as_deref())
            .or(project_default.as_deref())
            .map(str::trim)
            .filter(|value| !value.is_empty());

        // Same rebuild-before-resolve contract as `agent_for_session`.
        let pool = self.agent_pool().await;
        pool.ensure_pinned_agent(effective).await?;
        pool.resolve_agent_selector(effective)
    }

    /// A stored pin survives only while it still resolves.
    ///
    /// Deleting a profile leaves every thread pinned to it holding a session key
    /// naming a profile the pool does not have. Resolving that name errors, so
    /// an unfiltered stale pin bricks the thread: every later send fails with
    /// "Unknown agent" and there is nothing in the picker to change it with — the
    /// chip already paints the default, because a deleted profile has no row to
    /// paint. Dropping the stale pin is the only answer that keeps the chip and
    /// the run in agreement, and it is the same one `project_default_for_kind`
    /// makes for a stale project default.
    ///
    /// The key itself is left in place: re-creating a profile with that id
    /// restores the thread's pick rather than silently rewriting its history.
    async fn stored_pin_that_still_resolves(&self, stored: Option<String>) -> Option<String> {
        let name = stored?;
        let pool = self.agent_pool().await;
        // A pin to a connection model is materialised here, exactly as the
        // resolve below expects; a connection that went away is just as stale.
        pool.ensure_pinned_agent(Some(&name)).await.ok()?;
        pool.resolve_name(Some(&name)).ok().flatten()?;
        Some(name)
    }

    /// Return the configured project-default agent name when (a) the session is
    /// a `Project` kind (one with a project root set), (b) a project default is
    /// configured, and (c) that name resolves to a real profile in the current
    /// pool. Returns `None` for chat sessions, project sessions with no
    /// override, or a stale project default — the caller then falls back to the
    /// global default via `resolve_name`.
    async fn project_default_for_kind(
        &self,
        meta: Option<&shared::types::SessionMetadata>,
    ) -> Option<String> {
        let meta = meta?;
        if shared::types::session_kind(meta) != shared::types::SessionKind::Project {
            return None;
        }
        let config = Arc::clone(&self.runtime.generation().config);
        let configured = config.multi_agent.default_project_agent.as_deref()?.trim();
        if configured.is_empty() {
            return None;
        }
        // Validate the name resolves before returning it — a stale project
        // default must not break the session, it must fall back silently.
        // unwrap_or_default turns an unresolved name into None.
        let pool = self.agent_pool().await;
        pool.resolve_name(Some(configured)).ok().flatten()
    }

    pub async fn workspace_for_session(&self, session_id: &str) -> std::path::PathBuf {
        let selected = {
            let sessions = self.session_service();
            selected_project_root_from_meta(
                sessions.metadata(&session_id.to_string()).await.as_ref(),
            )
        };

        selected
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| self.runtime.generation().config.agent.workspace.clone())
    }

    pub async fn process_message(
        &self,
        session_id: String,
        user_message: &str,
        channel: &str,
        user_id: Option<&str>,
        requested_agent: Option<&str>,
    ) -> Result<(Option<String>, shared::types::AgentResponse)> {
        let selected_agent = self
            .agent_selector_for_session(&session_id, requested_agent)
            .await?;
        let overrides = self.session_generation_overrides(&session_id).await;
        let runtime_run = Some((self.runtime.clone(), uuid::Uuid::new_v4().to_string()));
        // Finalizes the supervisor registration if the handler future is
        // dropped before the terminal block below runs (client disconnect on
        // this inline path) — see SupervisedRunGuard.
        let mut supervised_guard: Option<SupervisedRunGuard> = None;
        let binding = if let Some((runtime, run_id)) = runtime_run.as_ref() {
            let generation = runtime.generation();
            let ticket = RunTicket {
                run_id: run_id.clone(),
                session_id: Some(session_id.clone()),
                kind: RunKind::Chat,
                parent_run_id: None,
                generation_id: generation.id,
                created_at: Utc::now(),
            };
            // Never fall back to an unbound run: a second concurrent message
            // on this session must get 409 (the register error maps to
            // CONFLICT via its "already active" wording), not silently
            // clobber the active run's in-process state and bypass
            // cancellation.
            runtime.runs().register(ticket).await?;
            // The supervisor snapshot starts Queued; flip it to Running so the
            // Command Center's status pill reports the truth for the run's
            // whole life (pause/resume/terminal flip it from here — without
            // this a running chat run reads "queued" until someone pauses it).
            runtime
                .runs()
                .transition(run_id, RunStatus::Running)
                .await?;
            supervised_guard = Some(SupervisedRunGuard::arm(runtime, run_id));
            let pause_signal = runtime.runs().pause_signal(run_id).await;
            match runtime.runs().cancellation_token(run_id).await {
                Some(cancellation) => {
                    // Grug Agents (P0): every ordinary send carries the chat
                    // swarm binding — `grug_agent` subagents (and
                    // domain-admitted waves) work with no swarm launch.
                    // Inner `None` = swarm disabled or no Small Brain, the
                    // same condition the registration arms under.
                    let swarm = generation
                        .swarm
                        .for_chat_run(
                            &session_id,
                            run_id,
                            &generation.config.security,
                            cancellation.clone(),
                        )
                        .await;
                    Some(runtime::agent::RunBindings {
                        run_id: run_id.clone(),
                        generation_id: generation.id,
                        cancellation,
                        pause: pause_signal,
                        approval_broker: None,
                        swarm,
                        consult: generation.consult.clone(),
                        router_probe: generation.router_probe.clone(),
                        benchmark: generation.benchmark.clone(),
                        benchmark_control: generation.benchmark_control.clone(),
                        wave_channel: None,
                        approved_command_prefixes: runtime.approvals().session_grants(&session_id),
                        approval_policy_override: None,
                        sandbox_read_only: false,
                    })
                }
                None => None,
            }
        } else {
            None
        };
        let result = if let Some(binding) = binding {
            self.agent_pool()
                .await
                .process_message_with_bindings_and_overrides(
                    session_id.clone(),
                    user_message,
                    channel,
                    user_id,
                    selected_agent.as_deref(),
                    binding,
                    overrides,
                )
                .await
        } else {
            self.agent_pool()
                .await
                .process_message_with_overrides(
                    session_id.clone(),
                    user_message,
                    channel,
                    user_id,
                    selected_agent.as_deref(),
                    overrides,
                )
                .await
        };
        if let Some((runtime, run_id)) = runtime_run {
            let status = if result.is_ok() {
                RunStatus::Completed
            } else {
                RunStatus::Failed
            };
            let _ = runtime.runs().transition(&run_id, status).await;
            let _ = runtime.runs().remove(&run_id).await;
        }
        if let Some(guard) = supervised_guard {
            guard.defuse();
        }
        if let Ok((ref agent_name, _)) = result {
            self.maybe_generate_session_title(session_id.clone(), agent_name.clone());
        }
        result
    }

    /// Run a supervised agent turn with a live activity sink — per-token
    /// deltas flow to the sink alongside the lifecycle events (run_started,
    /// tool_*, run_completed). Both async launch paths use this: the Brain
    /// Router (Auto mode renders live tokens for the chosen brain) and the
    /// Grug Swarm launch (the desktop renders the Big Brain's planning turn
    /// as a live bubble while it delegates). Title generation behaves
    /// identically to a whole-turn run.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn process_message_streaming_with_pool(
        &self,
        pool: Arc<AgentPool>,
        session_id: String,
        user_message: &str,
        channel: &str,
        user_id: Option<&str>,
        requested_agent: Option<&str>,
        activity_sink: runtime::agent::ActivitySink,
        bindings: runtime::agent::RunBindings,
        seat: runtime::agent::AgentSeat,
    ) -> Result<(Option<String>, shared::types::AgentResponse)> {
        let result = pool
            .process_message_streaming_with_bindings_in_seat(
                session_id.clone(),
                user_message,
                &[],
                channel,
                user_id,
                requested_agent,
                activity_sink,
                bindings,
                None,
                seat,
            )
            .await;
        if let Ok((ref agent_name, _)) = result {
            self.maybe_generate_session_title(session_id, agent_name.clone());
        }
        result
    }

    /// Route a chat message through the slash-command surface (`/goal`,
    /// `/plan`, `/status`, `/compact`, `/clear`, `/help`, `/skill`). Returns
    /// `Some(text)` when the message was a recognized command and was handled
    /// without an agent turn; `None` means "not a command — run the agent
    /// normally". `attachments` are the already-ingested message attachments
    /// (the `/goal` document bridge folds text ones into the objective).
    ///
    /// `/skill <name> [args]` is the one command that *forwards*: it hands
    /// back the loop's own directive (the skill body) plus the operator's own
    /// `/skill …` line, so the caller can run the turn with the skill active
    /// and keep the two voices apart in the transcript.
    pub(crate) async fn try_slash_command(
        &self,
        session_id: &str,
        text: &str,
        attachments: &[MessageAttachment],
    ) -> Result<SlashOutcome> {
        match runtime::dispatch_slash_command(&self.runtime, session_id, text, attachments).await? {
            runtime::SlashDispatch::NotACommand => Ok(SlashOutcome::NotACommand),
            runtime::SlashDispatch::Handled { response, receipt } => {
                Ok(SlashOutcome::Handled { response, receipt })
            }
            runtime::SlashDispatch::Forward {
                message,
                channel,
                operator_message,
            } => Ok(SlashOutcome::Forward {
                message,
                channel,
                operator_message,
            }),
        }
    }

    /// Persist the operator's own words for a forwarded command whose turn is
    /// the loop's directive (a force-loaded skill). The directive itself
    /// persists as a system note when the run starts, so without this row the
    /// transcript would show only the loop talking and never what the operator
    /// sent — and the client's optimistic echo of their message would have
    /// nothing to hand off to.
    pub(crate) async fn persist_slash_operator_message(
        &self,
        session_id: &str,
        operator_message: &str,
    ) {
        self.runtime
            .sessions()
            .append_message(
                &session_id.to_string(),
                shared::types::Message::user(operator_message),
            )
            .await;
    }

    /// Persist the operator's own command line as a transcript row. Split from
    /// the reply row because a command whose own rows can land first (see
    /// [`Self::persists_operator_row_first`]) must have this line on disk
    /// BEFORE its dispatch — its receipt is written during dispatch.
    pub async fn persist_slash_command(&self, session_id: &str, command: &str) {
        self.runtime
            .sessions()
            .append_message(
                &session_id.to_string(),
                shared::types::Message::user(command),
            )
            .await;
    }

    /// Persist a handled command's reply row, so chat clients' history refresh
    /// keeps it after the live bubble retires.
    pub(crate) async fn persist_slash_reply(&self, session_id: &str, response: &str) {
        self.runtime
            .sessions()
            .append_message(
                &session_id.to_string(),
                shared::types::Message::assistant(response),
            )
            .await;
    }

    /// True for a command whose own durable rows can land during dispatch, so
    /// the operator's command line must go to disk BEFORE it runs: `/compact`
    /// writes its receipt row inside the dispatch, and a `/goal` set can have
    /// the loop's iteration mark in the transcript before the send returns. A
    /// line appended afterwards would read as if the operator acted after the
    /// trace it describes.
    ///
    /// Ordering only — whether a reply row is owed at all is the runtime's
    /// call ([`runtime::SlashReceipt`] on the outcome).
    pub fn persists_operator_row_first(&self, command: &str) -> bool {
        let command = command.trim();
        command == "/compact" || command == "/goal" || command.starts_with("/goal ")
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn process_message_with_attachments(
        &self,
        session_id: String,
        user_message: &str,
        attachments: &[MessageAttachment],
        channel: &str,
        user_id: Option<&str>,
        requested_agent: Option<&str>,
        origin: Option<&str>,
    ) -> Result<(Option<String>, shared::types::AgentResponse)> {
        let selected_agent = self
            .agent_selector_for_session(&session_id, requested_agent)
            .await?;
        let overrides = self.session_generation_overrides(&session_id).await;
        let runtime = self.runtime.clone();
        let run_id = uuid::Uuid::new_v4().to_string();
        let generation_id = runtime.generation().id;

        // The run is detached from the request: it executes on its own task so
        // a disconnected REST caller (curl timeout, dropped connection) cannot
        // cancel it mid-tool. An aborted inline handler kills the run
        // at its next await point — the durable `agent_runs` row stays
        // `running` forever while the drop guards clean the registry entries
        // (supervisor ticket, per-agent active map), leaving a run that no
        // route can see or cancel (a duplicate send can sail
        // past the 409 guard onto the same session, leaving wedged runs
        // un-stoppable, and only a gateway restart cleans them). The
        // supervisor lifecycle lives inside the task now, so the registration
        // always exists exactly as long as the run, and the handler awaiting
        // the join handle simply loses its response when the client is gone.
        let task = tokio::spawn({
            let session_id = session_id.clone();
            let user_message = user_message.to_string();
            let attachments = attachments.to_vec();
            let channel = channel.to_string();
            let user_id = user_id.map(ToString::to_string);
            let origin = origin.map(str::to_string);
            let state = self.clone();
            async move {
                let ticket = RunTicket {
                    run_id: run_id.clone(),
                    session_id: Some(session_id.clone()),
                    kind: RunKind::Chat,
                    parent_run_id: None,
                    generation_id,
                    created_at: Utc::now(),
                };
                // Never fall back to an unbound run: a second concurrent message
                // on this session must get 409 (the register error maps to
                // CONFLICT via its "already active" wording), not silently
                // clobber the active run's in-process state and bypass
                // cancellation.
                runtime.runs().register(ticket).await?;
                // Same Running flip as the streaming path — one status vocabulary
                // for the Command Center across all send surfaces.
                runtime
                    .runs()
                    .transition(&run_id, RunStatus::Running)
                    .await?;
                let supervised_guard = SupervisedRunGuard::arm(&runtime, &run_id);
                let pause_signal = runtime.runs().pause_signal(&run_id).await;
                let generation = runtime.generation();
                let binding = match runtime.runs().cancellation_token(&run_id).await {
                    Some(cancellation) => {
                        // Grug Agents (P0): the chat swarm binding rides every
                        // ordinary send (see the streaming path note).
                        let swarm = generation
                            .swarm
                            .for_chat_run(
                                &session_id,
                                &run_id,
                                &generation.config.security,
                                cancellation.clone(),
                            )
                            .await;
                        Some(runtime::agent::RunBindings {
                            run_id: run_id.clone(),
                            generation_id,
                            cancellation,
                            pause: pause_signal,
                            approval_broker: None,
                            swarm,
                            consult: generation.consult.clone(),
                            router_probe: generation.router_probe.clone(),
                            benchmark: generation.benchmark.clone(),
                            benchmark_control: generation.benchmark_control.clone(),
                            wave_channel: None,
                            approved_command_prefixes: runtime
                                .approvals()
                                .session_grants(&session_id),
                            approval_policy_override: None,
                            sandbox_read_only: false,
                        })
                    }
                    None => None,
                };
                let pool = runtime.generation().agents.clone();
                let result = if let Some(binding) = binding {
                    pool.process_message_with_attachments_and_bindings_and_overrides(
                        session_id.clone(),
                        &user_message,
                        &attachments,
                        &channel,
                        user_id.as_deref(),
                        selected_agent.as_deref(),
                        binding,
                        overrides,
                        origin.as_deref(),
                    )
                    .await
                } else {
                    pool.process_message_with_attachments_and_overrides(
                        session_id.clone(),
                        &user_message,
                        &attachments,
                        &channel,
                        user_id.as_deref(),
                        selected_agent.as_deref(),
                        overrides,
                        origin.as_deref(),
                    )
                    .await
                };
                let status = if result.is_ok() {
                    RunStatus::Completed
                } else {
                    RunStatus::Failed
                };
                let _ = runtime.runs().transition(&run_id, status).await;
                let _ = runtime.runs().remove(&run_id).await;
                supervised_guard.defuse();
                if let Ok((ref agent_name, _)) = result {
                    state.maybe_generate_session_title(session_id.clone(), agent_name.clone());
                }
                result
            }
        });
        match task.await {
            Ok(Ok(result)) => Ok(result),
            Ok(Err(error)) => Err(error),
            Err(join) => Err(shared::error::Error::Agent(format!(
                "chat run task failed: {join}"
            ))),
        }
    }

    /// Streaming variant of `process_message_with_attachments`: forwards each
    /// content delta to `token_sink` so the SSE handler can relay it to the
    /// client. Title generation and agent selection behave identically to the
    /// non-streaming path.
    #[allow(clippy::too_many_arguments)]
    pub async fn process_message_streaming(
        &self,
        session_id: String,
        user_message: &str,
        attachments: &[MessageAttachment],
        channel: &str,
        user_id: Option<&str>,
        requested_agent: Option<&str>,
        activity_sink: runtime::agent::ActivitySink,
        origin: Option<&str>,
    ) -> Result<(Option<String>, shared::types::AgentResponse)> {
        let selected_agent = self
            .agent_selector_for_session(&session_id, requested_agent)
            .await?;
        let overrides = self.session_generation_overrides(&session_id).await;
        let runtime_run = Some((self.runtime.clone(), uuid::Uuid::new_v4().to_string()));
        // Finalizes the supervisor registration if this future is dropped
        // before the terminal block below runs (e.g. a runtime-shutdown task
        // abort) — see SupervisedRunGuard.
        let mut supervised_guard: Option<SupervisedRunGuard> = None;
        let binding = if let Some((runtime, run_id)) = runtime_run.as_ref() {
            let generation = runtime.generation();
            let ticket = RunTicket {
                run_id: run_id.clone(),
                session_id: Some(session_id.clone()),
                kind: RunKind::Chat,
                parent_run_id: None,
                generation_id: generation.id,
                created_at: Utc::now(),
            };
            // Never fall back to an unbound run: a second concurrent message
            // on this session must get 409 (the register error maps to
            // CONFLICT via its "already active" wording), not silently
            // clobber the active run's in-process state and bypass
            // cancellation.
            runtime.runs().register(ticket).await?;
            // Same Running flip as the streaming path — one status vocabulary
            // for the Command Center across all send surfaces.
            runtime
                .runs()
                .transition(run_id, RunStatus::Running)
                .await?;
            supervised_guard = Some(SupervisedRunGuard::arm(runtime, run_id));
            let pause_signal = runtime.runs().pause_signal(run_id).await;
            match runtime.runs().cancellation_token(run_id).await {
                Some(cancellation) => {
                    // Grug Agents (P0): the chat swarm binding rides every
                    // ordinary send — subagent calls work on this streaming
                    // path exactly as on the inline one.
                    let swarm = generation
                        .swarm
                        .for_chat_run(
                            &session_id,
                            run_id,
                            &generation.config.security,
                            cancellation.clone(),
                        )
                        .await;
                    Some(runtime::agent::RunBindings {
                        run_id: run_id.clone(),
                        generation_id: generation.id,
                        cancellation,
                        pause: pause_signal,
                        approval_broker: None,
                        swarm,
                        consult: generation.consult.clone(),
                        router_probe: generation.router_probe.clone(),
                        benchmark: generation.benchmark.clone(),
                        benchmark_control: generation.benchmark_control.clone(),
                        wave_channel: None,
                        approved_command_prefixes: runtime.approvals().session_grants(&session_id),
                        approval_policy_override: None,
                        sandbox_read_only: false,
                    })
                }
                None => None,
            }
        } else {
            None
        };
        let result = if let Some(binding) = binding {
            self.agent_pool()
                .await
                .process_message_streaming_with_bindings_and_overrides(
                    session_id.clone(),
                    user_message,
                    attachments,
                    channel,
                    user_id,
                    selected_agent.as_deref(),
                    activity_sink,
                    Some(binding),
                    overrides,
                    origin,
                )
                .await
        } else {
            self.agent_pool()
                .await
                .process_message_streaming_with_overrides(
                    session_id.clone(),
                    user_message,
                    attachments,
                    channel,
                    user_id,
                    selected_agent.as_deref(),
                    activity_sink,
                    overrides,
                    origin,
                )
                .await
        };
        if let Some((runtime, run_id)) = runtime_run {
            let status = if result.is_ok() {
                RunStatus::Completed
            } else {
                RunStatus::Failed
            };
            let _ = runtime.runs().transition(&run_id, status).await;
            let _ = runtime.runs().remove(&run_id).await;
        }
        if let Some(guard) = supervised_guard {
            guard.defuse();
        }
        if let Ok((ref agent_name, _)) = result {
            self.maybe_generate_session_title(session_id.clone(), agent_name.clone());
        }
        result
    }

    /// Read the per-session generation overrides (`oxagent.temperature` and
    /// `oxagent.reasoning_effort` metadata) in one metadata read. Applied per
    /// turn via a scoped provider copy in the fleet — the pooled provider is
    /// never mutated.
    async fn session_generation_overrides(
        &self,
        session_id: &str,
    ) -> runtime::agent::GenerationOverrides {
        let meta = self
            .session_service()
            .metadata(&session_id.to_string())
            .await;
        let temperature = meta.as_ref().and_then(|meta| {
            // Stored/wired as f64 (exact decimal round-trip); narrowed to f32
            // only here for the provider's with_temperature — the same f32 the
            // decimal maps to, so generation is unchanged.
            shared::types::temperature_override(meta).map(|t| t as f32)
        });
        let reasoning_effort = meta
            .as_ref()
            .and_then(shared::types::reasoning_effort_override);
        runtime::agent::GenerationOverrides {
            temperature,
            reasoning_effort,
        }
    }

    /// Spawn a background title-generation task for `session_id` if its title
    /// is still a placeholder. The selected agent's provider is reused so the
    /// title comes from the same model that answered the chat. The body is
    /// shared with the run-terminal watcher (session_title.rs) so the
    /// send-path and drain-path triggers can't drift.
    fn maybe_generate_session_title(&self, session_id: String, selected_agent: Option<String>) {
        session_title::spawn_title_generation(&self.runtime, session_id, selected_agent);
    }

    pub(crate) async fn inspect_context_for_session(
        &self,
        session_id: &str,
        message: &str,
        requested_agent: Option<&str>,
    ) -> Result<(Option<String>, runtime::agent::ContextUsageReport)> {
        let selected_agent = self
            .agent_selector_for_session(session_id, requested_agent)
            .await?;
        self.agent_pool()
            .await
            .inspect_context(session_id, message, selected_agent.as_deref())
            .await
    }

    pub async fn active_run_for_session(
        &self,
        session_id: &str,
    ) -> Option<runtime::agent::RunState> {
        self.agent_pool()
            .await
            .active_run(&session_id.to_string())
            .await
    }

    /// The poll-shaped light view for `?detail=false` polls — the same map
    /// `active_run_for_session` clones, mapped under the agent's read lock
    /// so the history Vecs are never copied (F-DP-22's remaining half).
    pub(crate) async fn active_run_light_for_session(
        &self,
        session_id: &str,
    ) -> Option<runtime::agent::ActiveRunLight> {
        self.agent_pool()
            .await
            .active_run_light(&session_id.to_string())
            .await
    }

    /// Liveness predicate for a session's run — the boolean callers'
    /// alternative to `active_run_for_session`, which clones the whole live
    /// `RunState` per call (F-DP-22).
    pub async fn has_active_run(&self, session_id: &str) -> bool {
        self.agent_pool()
            .await
            .has_active_run(&session_id.to_string())
            .await
    }
}

#[cfg(test)]
mod constant_time_eq_tests {
    use super::constant_time_eq;

    #[test]
    fn equal_strings_match() {
        assert!(constant_time_eq("a1b2c3", "a1b2c3"));
        assert!(constant_time_eq("", ""));
    }

    #[test]
    fn any_difference_rejects() {
        // Same length, first byte and last byte differ.
        assert!(!constant_time_eq("a1b2c3", "b1b2c3"));
        assert!(!constant_time_eq("a1b2c3", "a1b2c4"));
        // Common prefix must not count as a partial match.
        assert!(!constant_time_eq("a1b2c3", "a1b2c4"));
        // Length mismatch (length is not secret — tokens are 64 hex chars).
        assert!(!constant_time_eq("a1b2c3", "a1b2c3d4"));
        assert!(!constant_time_eq("a1b2c3", ""));
    }
}

#[cfg(test)]
mod supervised_run_guard_tests {
    use super::*;

    fn ticket(run_id: &str) -> RunTicket {
        RunTicket {
            run_id: run_id.into(),
            session_id: Some("sess-guard".into()),
            kind: RunKind::Chat,
            parent_run_id: None,
            generation_id: 1,
            created_at: Utc::now(),
        }
    }

    ///, gateway half: an inline send whose handler future is
    /// dropped mid-run (client disconnect) must not leave its supervisor
    /// registration `Running` forever — the leak made every later register
    /// for the session 409 "already has an active top-level run".
    #[tokio::test]
    async fn dropped_guard_finalizes_the_leaked_registration() {
        let runs = Arc::new(runtime::HostRunSupervisor::new());
        runs.register(ticket("run-1")).await.unwrap();
        runs.transition("run-1", RunStatus::Running).await.unwrap();

        drop(SupervisedRunGuard {
            runs: Arc::clone(&runs),
            run_id: "run-1".to_string(),
            armed: true,
        });

        // The finalize runs on a spawned task — poll for it briefly.
        for _ in 0..200 {
            if runs.snapshot("run-1").await.unwrap().is_none() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("the dropped guard never finalized the leaked registration");
    }

    #[tokio::test]
    async fn defused_guard_keeps_the_registration_until_the_normal_finalize() {
        let runs = Arc::new(runtime::HostRunSupervisor::new());
        runs.register(ticket("run-1")).await.unwrap();
        runs.transition("run-1", RunStatus::Running).await.unwrap();

        let guard = SupervisedRunGuard {
            runs: Arc::clone(&runs),
            run_id: "run-1".to_string(),
            armed: true,
        };
        guard.defuse();
        // The defused guard must NOT finalize on drop, and the finalize runs on
        // a spawned task: only a bounded wait can observe the absence.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await; // negative-wait: a wrong defuse finalizes on a spawned task, so absence needs a bound
        assert!(
            runs.snapshot("run-1").await.unwrap().is_some(),
            "a defused guard must leave the live run's registration alone"
        );
    }
}
