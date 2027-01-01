use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Weak,
};

use arc_swap::ArcSwap;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::runtime_guard::RuntimeGuard;
use agent::AgentPool;
use brain_router::RouterEngine;
use config::Config;
use memory::Store;
use shared::error::Result;
use shared::events::{BroadcastEventHub, EventHub};
use shared::supervisor::RunSupervisor;
use shared::swarm::{SwarmEventSink, SwarmProgressEvent, SwarmRunContext};
use swarm::PoolOrchestrator;
use tools::{SwarmOrchestrator, ToolCatalog, ToolCatalogBuilder};

use crate::services::RuntimeServices;
use crate::supervisor::HostRunSupervisor;
use crate::work::WorkDriver;

/// How long `Runtime::shutdown` gives cancelled session workers to finish
/// their cancellation before the run drain proceeds. Part of the G8 budget —
/// see `Runtime::shutdown` for the arithmetic against the desktop shell's
/// SIGKILL window.
const SHUTDOWN_WORKER_DRAIN: std::time::Duration = std::time::Duration::from_secs(2);

/// How long `Runtime::shutdown` gives cancelled runs to observe their
/// cancellation before `finalize_at_shutdown` terminalizes whatever is left.
/// Part of the G8 budget — see `Runtime::shutdown`.
const SHUTDOWN_RUN_DRAIN: std::time::Duration = std::time::Duration::from_secs(4);

/// A run-scoped swarm constructor. It carries only immutable generation state;
/// each invocation gets a fresh immutable context with the real run identity.
#[derive(Clone)]
pub struct SwarmFactory {
    pool: Weak<AgentPool>,
    config: Arc<config::SwarmConfig>,
    small_brain_agents: Arc<HashSet<String>>,
    /// Every configured agent profile id (any role). The composer's subagent
    /// picks are validated against this set — an explicit session pick
    /// outranks the role taxonomy, so a Big-marked or unmarked profile is a
    /// legitimate worker when the session's roster names it.
    configured_agents: Arc<HashSet<String>>,
    event_sink: Option<Arc<dyn SwarmEventSink>>,
    activity_sink: Option<agent::ActivitySink>,
    supervisor: Option<Arc<dyn RunSupervisor>>,
    generation_id: u64,
    /// Live-wave boards for in-flight waves, shared by every orchestrator
    /// this factory builds (the factory is cloned per generation handle; the
    /// Arc keeps one registry per generation). The gateway's mid-run
    /// steering path posts operator notes through it.
    wave_registry: Arc<swarm::WaveBoardRegistry>,
    /// The `[grug_agents]` config section — the config-form type table and
    /// the per-worker thinking defaults. Empty when the section is absent.
    agent_types: Arc<config::GrugAgentsConfig>,
    /// The spawning session's turn ceiling (`[agent.loop] max_turns`),
    /// stamped into every context this factory builds. `[swarm]
    /// max_iterations` unset means a child inherits this instead of the
    /// worker profile's own cap. `None` keeps the legacy fallback for
    /// direct constructors and tests.
    parent_max_turns: Option<u64>,
}

impl std::fmt::Debug for SwarmFactory {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SwarmFactory")
            .field("small_brain_agents", &self.small_brain_agents)
            .field("has_event_sink", &self.event_sink.is_some())
            .field("has_activity_sink", &self.activity_sink.is_some())
            .finish()
    }
}

impl SwarmFactory {
    pub fn new(
        pool: Weak<AgentPool>,
        config: Arc<config::SwarmConfig>,
        small_brain_agents: HashSet<String>,
    ) -> Self {
        Self {
            pool,
            config,
            small_brain_agents: Arc::new(small_brain_agents),
            configured_agents: Arc::new(HashSet::new()),
            event_sink: None,
            activity_sink: None,
            supervisor: None,
            generation_id: 0,
            wave_registry: Arc::new(swarm::WaveBoardRegistry::new()),
            agent_types: Arc::new(config::GrugAgentsConfig::default()),
            parent_max_turns: None,
        }
    }

    /// Carry the full configured-profile id set into every orchestrator this
    /// factory builds. Called at generation build; an unset set keeps the
    /// legacy behavior (smalls only) for direct constructors and tests.
    pub fn with_configured_agents(mut self, configured_agents: HashSet<String>) -> Self {
        self.configured_agents = Arc::new(configured_agents);
        self
    }

    /// Carry the `[grug_agents]` config section into every orchestrator this
    /// factory builds (type resolution) and read it in `for_chat_run` (the
    /// roster cascade's middle layer). Called at generation build.
    pub fn with_agent_types(mut self, agent_types: Arc<config::GrugAgentsConfig>) -> Self {
        self.agent_types = agent_types;
        self
    }

    /// Carry the spawning session's turn ceiling (`[agent.loop] max_turns`)
    /// into every context this factory builds. Called at generation build;
    /// an unset value keeps the legacy fallback for direct constructors and
    /// tests. A context that already carries a cap keeps it — the field is
    /// the face's override, the factory is the launch's default.
    pub fn with_parent_max_turns(mut self, parent_max_turns: u64) -> Self {
        self.parent_max_turns = Some(parent_max_turns);
        self
    }

    fn with_event_hub(
        mut self,
        events: Arc<dyn EventHub>,
        store: Arc<Store>,
        supervisor: Arc<dyn RunSupervisor>,
        generation_id: u64,
    ) -> Self {
        let event_sink = Arc::new(RuntimeSwarmEventSink {
            events: Arc::clone(&events),
            store,
        });
        // Forward the FULL envelope — session/run scalars plus the swarm
        // child ref when the run is a swarm child. Stripping to the bare
        // activity here is what kept live child timelines dark: without the
        // ref, neither the per-run swarm SSE filter nor the desktop's child
        // fold could route the event.
        let activity_sink: agent::ActivitySink = Arc::new(move |event| {
            let _ = events.emit(shared::events::RuntimeEvent {
                sequence: 0,
                occurred_at: event.timestamp,
                session_id: Some(event.session_id.to_string()),
                run_id: Some(event.run_id.to_string()),
                payload: shared::events::RuntimeEventPayload::AgentActivity(event),
            });
        });
        self.event_sink = Some(event_sink);
        self.activity_sink = Some(activity_sink);
        self.supervisor = Some(supervisor);
        self.generation_id = generation_id;
        self
    }

    pub fn for_run(&self, context: SwarmRunContext) -> Option<Arc<dyn SwarmOrchestrator>> {
        self.build_orchestrator(context, false)
    }

    /// The shared construction path. `process_flow` opts the run's children
    /// into the process-wide AIMD controller on top of the launch's own
    /// width gate — chat subagents only (`for_chat_run`); launches, benchmark
    /// cells, and CLI runs stay hermetic (a scored surface can never couple
    /// to whatever else the process is doing).
    fn build_orchestrator(
        &self,
        context: SwarmRunContext,
        process_flow: bool,
    ) -> Option<Arc<dyn SwarmOrchestrator>> {
        // Master switch: with `[swarm] enabled = false` the orchestrator is
        // never bound, so every swarm dispatch path sees the same "unavailable"
        // state as a generation without a factory.
        if !self.config.enabled {
            return None;
        }
        // Stamp the launch's parent turn ceiling into the context — the face
        // (or test) that set one explicitly keeps it.
        let mut context = context;
        context.parent_max_turns = context.parent_max_turns.or(self.parent_max_turns);
        let mut orchestrator = PoolOrchestrator::new(
            self.pool.clone(),
            Arc::clone(&self.config),
            self.small_brain_agents.as_ref().clone(),
            context,
        )
        .with_process_flow(process_flow);
        if let Some(sink) = &self.event_sink {
            orchestrator = orchestrator.with_event_sink(Arc::clone(sink));
        }
        if let Some(sink) = &self.activity_sink {
            orchestrator = orchestrator.with_activity_sink(Arc::clone(sink));
        }
        if let Some(supervisor) = &self.supervisor {
            orchestrator = orchestrator.with_supervisor(Arc::clone(supervisor), self.generation_id);
        }
        orchestrator = orchestrator.with_wave_registry(Arc::clone(&self.wave_registry));
        orchestrator = orchestrator.with_agent_types(Arc::clone(&self.agent_types));
        Some(Arc::new(orchestrator))
    }

    /// Post an operator note onto the session's live wave board(s) — the
    /// steering × swarm join (steered messages) and the direct board-post
    /// route both come through here. Children that consult `swarm_channel`
    /// mid-wave read the note verbatim (attributed `operator (steer)` or
    /// `operator`) instead of waiting for the whole wave to finish. Returns
    /// one landing per live board that accepted the note — empty when no
    /// wave is live (for steers the next-turn contract is the inbox
    /// waiter's, unchanged) or every live board rejected the note.
    pub async fn post_operator_wave_note(
        &self,
        session_id: &str,
        message: &str,
    ) -> Vec<swarm::OperatorNoteLanding> {
        self.wave_registry
            .post_operator_note(session_id, message)
            .await
    }

    /// Snapshot the session's live wave boards — the operator's READ side of
    /// the board (the steer above is the write). Live waves only, in wave
    /// order; empty when no wave is in flight.
    /// The board read with history: the live waves merged with the durable
    /// trail (`swarm_wave_notes`, persisted at each wave's drain), keyed by
    /// the true wave index — so a multi-wave run keeps earlier waves' notes
    /// visible while a later wave is live (a live wave shadows its own trail
    /// rows; drained waves come back from the trail). `historical` is true
    /// only when no wave is live and everything returned is the trail — the
    /// same flag the route has always marked, so clients can keep
    /// distinguishing "live board" from "post-run trail".
    pub async fn wave_board_with_history(
        &self,
        session_id: &str,
    ) -> shared::error::Result<(Vec<swarm::WaveBoardSnapshot>, bool)> {
        let live = self.wave_registry.snapshot_notes(session_id);
        // The factory holds only a Weak pool handle (generations are
        // replaceable); a torn-down generation has no history to serve.
        let rows = if let Some(pool) = self.pool.upgrade() {
            match pool.memory_handle() {
                Some(memory) => memory.list_swarm_wave_notes(session_id).await?,
                None => Vec::new(),
            }
        } else {
            Vec::new()
        };
        // Trail rows first (wave → notes in post order), then the live waves
        // overwrite their own wave keys — a live board is fresher than its
        // trail rows by construction, and the key makes a wave that drained
        // between the two reads resolve deterministically to the live side.
        let mut merged: std::collections::BTreeMap<i64, Vec<tools::WaveNote>> =
            std::collections::BTreeMap::new();
        for row in rows {
            // `created_at` is stored as ISO-8601 TEXT; an unparseable legacy
            // value falls back to the epoch rather than failing the read.
            let at = chrono::DateTime::parse_from_rfc3339(&row.created_at)
                .map(|dt| dt.with_timezone(&chrono::Utc))
                .unwrap_or_default();
            merged.entry(row.wave).or_default().push(tools::WaveNote {
                seq: row.seq as u64,
                author: row.author,
                at,
                message: row.message,
            });
        }
        for wave in live {
            merged.insert(wave.wave as i64, wave.notes);
        }
        let waves = merged
            .into_iter()
            .map(|(wave, notes)| swarm::WaveBoardSnapshot {
                wave: wave.max(0) as usize,
                notes,
            })
            .collect::<Vec<_>>();
        let historical = self.wave_registry.snapshot_notes(session_id).is_empty();
        Ok((waves, historical))
    }

    /// Worker slot count a caller should request when it has no per-run
    /// preference (benchmark harness-ability cells). Mirrors `[swarm]
    /// default_workers`.
    pub fn default_workers(&self) -> usize {
        self.config.default_workers as usize
    }

    /// The configured small-brain profile ids the orchestrator round-robins
    /// across. Benchmark harness-ability cells pass these as `worker_profiles`
    /// (validated at generation build, so they're safe to hand straight in).
    pub fn small_brain_agents(&self) -> Arc<HashSet<String>> {
        Arc::clone(&self.small_brain_agents)
    }

    /// The chat-run swarm binding (Grug Agents, P0): a `SwarmRunContext`
    /// scoped to an ordinary run, so every chat/Auto/goal/scheduled turn can
    /// delegate — `grug_agent` subagents, and (once domain-admitted) waves —
    /// without a swarm launch. `None` keeps the run un-wired: when
    /// `[swarm] enabled = false` or no agent profile is configured at all —
    /// matching the `grug_agent` registration condition so the tool never
    /// ships as a dead schema.
    ///
    /// The roster cascade: the session's composer picks (`oxagent.
    /// grug_roster.workers`, which may name ANY configured profile — an
    /// explicit session pick outranks the role taxonomy) → else all
    /// configured Small Brains → else, when no Small Brain is configured,
    /// every configured profile (a single-model setup self-delegates; a
    /// fresh child context is still a fresh context). Name-sorted for
    /// deterministic rotation; width is the session roster's `worker_count`
    /// when set, else `[swarm] default_workers`, clamped to `max_workers` —
    /// the UI's worker-slot dial persists onto the roster so it reaches
    /// delegated waves, not just explicit launches. Child lifetime belongs to
    /// the WAVE, never to the turn
    /// that spawned it: `parent_turn` is accepted only as provenance, and the
    /// context carries a fresh wave token no parent-turn cancel can reach. A
    /// superseded turn, a dropped stream, or an await-point drop therefore
    /// leaves live children running to a terminal record; they are stopped by
    /// `swarm_steer { action: "stop" }`, by a wave-level abort, or by
    /// cancelling the child's own session run. The session's effective
    /// approval policy
    /// (`oxagent.approval_policy` override → the supplied config default)
    /// governs the children's approval stops.
    ///
    /// The two operator arms resolve HERE, against the parent session's own
    /// posture: `direct_writes` (the roster flag, verbatim) and
    /// `full_access_children` (unattended approval AND a full-access sandbox
    /// whose override the network policy admits — the slash-status Full Access
    /// derivation — with the roster's explicit `false` as the veto). A Full
    /// Access run hands its own reach to its children, so delegated work never
    /// lands in a tighter box than the parent, and a child never exceeds its
    /// parent's tier. Observability rides `for_run`'s sinks: chat children
    /// emit the same progress envelopes and persist into
    /// `swarm_runs`/`swarm_children` as launched children do.
    pub async fn for_chat_run(
        &self,
        session_id: &str,
        run_id: &str,
        security: &config::SecurityConfig,
        _parent_turn: tokio_util::sync::CancellationToken,
    ) -> Option<Arc<dyn SwarmOrchestrator>> {
        if !self.config.enabled || self.configured_agents.is_empty() {
            return None;
        }
        // The session's metadata, read once for the three Grug lookups below
        // (approval policy, sandbox mode, roster). A metadata read failure
        // degrades to the defaults — a chat subagent must never fail the
        // send over a lookup.
        let metadata = match self.pool.upgrade() {
            Some(pool) => match pool.memory_handle() {
                Some(memory) => memory.get_session_metadata(&session_id.to_string()).await,
                None => None,
            },
            None => None,
        };
        // The session's effective approval policy: the per-session override
        // wins, else the caller's config default.
        let approval = metadata
            .as_ref()
            .and_then(shared::types::approval_policy_override)
            .and_then(|raw| {
                serde_json::from_value::<config::ApprovalPolicy>(serde_json::Value::String(
                    raw.to_string(),
                ))
                .ok()
            })
            .unwrap_or(security.approval_policy);
        let approval_policy = approval_policy_string(approval);
        // The session's effective sandbox mode, with the same resolve-time
        // invariant the status surface applies: a full-access override is
        // honored only when the operator's network policy admits it.
        let sandbox = metadata
            .as_ref()
            .and_then(shared::types::sandbox_mode_override)
            .and_then(|raw| {
                serde_json::from_value::<config::SandboxMode>(serde_json::Value::String(
                    raw.to_string(),
                ))
                .ok()
            })
            .filter(|mode| {
                !matches!(mode, config::SandboxMode::FullAccess) || security.network_policy.enabled
            })
            .unwrap_or(security.sandbox_mode);
        // The session's Grug Agents roster (the Subagents pill + panel), resolved
        // LIVE — the same rule Crews follow at launch ("the planner is
        // deliberately not frozen; it resolves live"): a roster naming a
        // since-deleted profile drops it with a warn; if nothing survives, the
        // cascade default. Never fail the send because a saved roster went
        // stale.
        let roster = metadata
            .as_ref()
            .and_then(shared::types::grug_roster_override);
        let smalls: Vec<String> = {
            let mut names: Vec<String> = self.small_brain_agents.iter().cloned().collect();
            names.sort();
            names
        };
        let all_workers: Vec<String> = {
            let mut names: Vec<String> = self.configured_agents.iter().cloned().collect();
            names.sort();
            names
        };
        let cascade_default = if smalls.is_empty() {
            all_workers
        } else {
            smalls.clone()
        };
        let worker_profiles: Vec<String> = match roster
            .as_ref()
            .and_then(|roster| roster.workers.clone())
        {
            Some(requested) if !requested.is_empty() => {
                let mut kept: Vec<String> = requested
                    .into_iter()
                    .filter(|id| self.configured_agents.contains(id))
                    .collect();
                kept.sort();
                kept.dedup();
                if kept.is_empty() {
                    tracing::warn!(
                        session = %session_id,
                        "grug roster names no surviving profile — falling back to the cascade default"
                    );
                    cascade_default
                } else {
                    kept
                }
            }
            _ => cascade_default,
        };
        // Per-worker thinking levels: roster keys kept only when they name an
        // effective member (a stale key after a roster narrowing drops with a
        // warn) and parse as efforts (the route validates at PATCH; a direct
        // metadata write could still smuggle a bad level past us).
        let mut roster_levels: std::collections::BTreeMap<String, String> =
            self.agent_types.default_reasoning.clone();
        if let Some(session_levels) = roster
            .as_ref()
            .and_then(|roster| roster.worker_reasoning.clone())
        {
            if !session_levels.is_empty() {
                // Session levels shadow the config defaults per profile.
                roster_levels.extend(session_levels);
            }
        }
        let worker_reasoning: std::collections::HashMap<String, shared::ReasoningEffort> =
            roster_levels
                .into_iter()
                .filter(|(id, level)| {
                    let member = worker_profiles.contains(id);
                    let parsed = shared::ReasoningEffort::parse(level).is_some();
                    if member && !parsed {
                        tracing::warn!(
                            session = %session_id,
                            worker = %id,
                            "grug roster carries an unparseable thinking level — using the profile default"
                        );
                    }
                    member && parsed
                })
                .filter_map(|(id, level)| {
                    shared::ReasoningEffort::parse(&level).map(|effort| (id, effort))
                })
                .collect();
        let worker_count = roster
            .as_ref()
            .and_then(|roster| roster.worker_count)
            .map(|count| count as usize)
            .unwrap_or(self.config.default_workers as usize)
            .clamp(1, self.config.max_workers as usize);
        // The two operator arms. `direct_writes` is the roster flag verbatim.
        // `full_access_children` follows the parent session's own Full Access
        // posture: a Full Access run hands its reach to every child it spawns
        // — waves included, so a delegated build keeps the host path, its
        // network and its credentials — and the roster may veto that hand-down
        // with an explicit `false`. Plan mode is the one hold that outranks the
        // tier: its read-only contract would leak through delegation, so an
        // armed plan keeps every child in the confined seat. The cascade rule
        // holds by construction — the child's tier is the parent's, never more.
        let plan_armed = metadata
            .as_ref()
            .and_then(shared::types::plan_mode_override)
            .unwrap_or(false);
        let full_access_children = roster.as_ref().and_then(|r| r.full_access_children)
            != Some(false)
            && !plan_armed
            && matches!(approval, config::ApprovalPolicy::Unattended)
            && matches!(sandbox, config::SandboxMode::FullAccess);
        let context = SwarmRunContext {
            swarm_run_id: run_id.to_string(),
            worker_count,
            approval_policy,
            worker_profiles,
            parent_session_id: session_id.to_string(),
            started_at: chrono::Utc::now(),
            child_channel: self.config.child_channel,
            child_sandbox_mode: None,
            apply_policy: "agent".to_string(),
            // Child lifetime belongs to the WAVE, never to this turn: the
            // turn's own token is deliberately not stamped here. A superseded
            // turn, a disconnected stream, or an await-point drop cancels the
            // turn and must leave live children running to a terminal record
            // (observed live: a planner steer cancelled every child mid-model
            // call and their work died with them). Explicit stops reach
            // children by other routes — `swarm_steer { action: "stop" }` per
            // child, a wave-level abort, or cancelling the child's own
            // session run.
            cancel_token: Some(tokio_util::sync::CancellationToken::new()),
            worker_reasoning,
            direct_writes: roster.as_ref().map(|r| r.direct_writes) == Some(Some(true)),
            full_access_children,
            // The parent session's own network posture, and a CEILING: an armed
            // parent grants its children the same reach, and a confined one
            // leaves them confined — a worker profile's network default is
            // never a widening grant.
            parent_network: security.network_policy,
            parent_max_turns: None,
        };
        // Chat subagents share the process-wide AIMD controller: concurrent
        // sessions' children are one fleet against the provider account's
        // rate limits.
        self.build_orchestrator(context, true)
    }
}

struct RuntimeSwarmEventSink {
    events: Arc<dyn EventHub>,
    store: Arc<Store>,
}

impl std::fmt::Debug for RuntimeSwarmEventSink {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RuntimeSwarmEventSink")
            .finish_non_exhaustive()
    }
}

impl SwarmEventSink for RuntimeSwarmEventSink {
    fn emit(&self, event: SwarmProgressEvent) {
        let _ = self.events.emit(shared::events::RuntimeEvent {
            sequence: 0,
            occurred_at: chrono::Utc::now(),
            session_id: Some(event.session_id.clone()),
            run_id: Some(event.swarm_run_id.clone()),
            payload: shared::events::RuntimeEventPayload::SwarmProgress(event.clone()),
        });

        let Some(child_session_id) = event.child_session_id.clone() else {
            return;
        };
        let store = Arc::clone(&self.store);
        let status = match event.phase {
            shared::swarm::SwarmPhase::Started => "started",
            shared::swarm::SwarmPhase::Completed => "completed",
            shared::swarm::SwarmPhase::MaxIterations => "max_iterations",
            shared::swarm::SwarmPhase::Cancelled => "cancelled",
            shared::swarm::SwarmPhase::Failed => "failed",
        };
        // Only a real terminal phase settles the parent: a child out of turns or
        // a child the operator stopped leaves the wave running.
        let parent_status = match event.phase {
            shared::swarm::SwarmPhase::Started
            | shared::swarm::SwarmPhase::MaxIterations
            | shared::swarm::SwarmPhase::Cancelled => "running",
            shared::swarm::SwarmPhase::Completed => "completed",
            shared::swarm::SwarmPhase::Failed => "failed",
        };
        // R30: the terminal event's artifact summary is the truth
        // for the row's artifact columns and integration state. A child that
        // captured nothing (read-only, denied write, failed run, clean
        // worktree) is `no_changes` — `pending_review` implied integrable
        // work forever on children that will never be applied.
        let (artifact_ref, artifact_commit, integration_state) =
            artifact_row_fields(event.artifact.as_ref());
        // A terminal child can be the last one working on a wave whose
        // delegating turn has already ended — that turn's own settle already
        // ran, so this write is the only chance to close the row.
        let child_terminal = !matches!(event.phase, shared::swarm::SwarmPhase::Started);
        tokio::spawn(async move {
            let child = store
                .upsert_swarm_child(
                    &event.swarm_run_id,
                    &child_session_id,
                    event.wave_index,
                    event.child_index,
                    &event.specialist,
                    &event.task_preview,
                    status,
                    artifact_ref.as_deref(),
                    artifact_commit.as_deref(),
                    integration_state,
                    event.step_count.map(|steps| steps as i64),
                )
                .await;
            if let Err(_error) = child {
                // The child row FK-references swarm_runs. Chat-path swarms
                // create the parent at launch, but benchmark cells run their
                // own orchestrator without that launch ceremony — so create
                // the parent (idempotently) and retry before giving up.
                if let Err(parent) = store
                    .upsert_swarm_run(
                        &event.swarm_run_id,
                        &event.session_id,
                        &event.task_preview,
                        parent_status,
                        1,
                        "unattended",
                        &chrono::Utc::now(),
                        None,
                        None,
                        None,
                    )
                    .await
                {
                    tracing::warn!(error = %parent, run_id = %event.swarm_run_id, child = %child_session_id, "failed to create swarm parent row for benchmark cell");
                    return;
                }
                // This fallback only runs where no launch ceremony created the
                // row, so mark it delegated: the delegating run's terminal
                // settle owns closing it, and a launch-owned row must never be
                // touched there.
                if let Err(error) = store
                    .set_swarm_run_origin(&event.swarm_run_id, "delegated")
                    .await
                {
                    tracing::warn!(
                        error = %error,
                        run_id = %event.swarm_run_id,
                        "failed to stamp the delegated swarm row's origin"
                    );
                }
                if let Err(error) = store
                    .upsert_swarm_child(
                        &event.swarm_run_id,
                        &child_session_id,
                        event.wave_index,
                        event.child_index,
                        &event.specialist,
                        &event.task_preview,
                        status,
                        artifact_ref.as_deref(),
                        artifact_commit.as_deref(),
                        integration_state,
                        event.step_count.map(|steps| steps as i64),
                    )
                    .await
                {
                    tracing::warn!(error = %error, run_id = %event.swarm_run_id, child = %child_session_id, "failed to persist swarm child progress");
                }
            }
            if child_terminal {
                settle_delegated_wave_after_child(&store, &event.swarm_run_id).await;
            }
        });
    }
}

/// Close a `delegated` wave row once its last child is terminal. A child's
/// lifetime belongs to the wave, not the turn that delegated it: the turn's
/// own finalize can find children still working and leave the row `running`,
/// and nothing else would ever close it — the snapshot poll would never
/// finalize, and startup recovery would read the run as interrupted. The row's
/// outcome is the delegating run's terminal status, so nothing settles while
/// that run is still live (it may open another wave).
async fn settle_delegated_wave_after_child(store: &Store, run_id: &str) {
    let Ok(Some(run)) = store.get_swarm_run(run_id).await else {
        return;
    };
    if run.origin != "delegated" || !matches!(run.status.as_str(), "queued" | "running") {
        return;
    }
    let Ok(Some(delegating_run)) = store.get_agent_run(run_id).await else {
        return;
    };
    let Some(status) = shared::swarm::wave_status_for_run(&delegating_run.status) else {
        return;
    };
    if let Err(error) = store
        .settle_delegated_wave_if_finished(run_id, status, delegating_run.error.as_deref())
        .await
    {
        tracing::warn!(
            error = %error,
            run_id,
            "failed to settle the delegated wave row after its last child"
        );
    }
}

/// Map a terminal progress event's artifact summary onto the `swarm_children`
/// row fields: (artifact_ref, artifact_commit, integration_state). A captured
/// artifact (ref + commit both present) is `pending_review` — there IS
/// integrable work. Everything else — no summary at all (read-only child,
/// denied write, failed run) or a summary without a commit (a clean
/// worktree) — is `no_changes`, the honest terminal state for a child that
/// will never be applied.
fn artifact_row_fields(
    artifact: Option<&shared::swarm::SwarmArtifactSummary>,
) -> (Option<String>, Option<String>, &'static str) {
    match artifact {
        Some(summary) => match (&summary.ref_name, &summary.commit_sha) {
            (Some(ref_name), Some(commit_sha)) => (
                Some(ref_name.clone()),
                Some(commit_sha.clone()),
                "pending_review",
            ),
            _ => (None, None, "no_changes"),
        },
        None => (None, None, "no_changes"),
    }
}

/// All immutable provider/tool/extension state used by a run.
pub struct RuntimeGeneration {
    pub id: u64,
    pub config: Arc<Config>,
    pub agents: Arc<AgentPool>,
    pub router: Option<Arc<dyn RouterEngine>>,
    /// Live-router probe broker — wraps the engine + the candidate roster so
    /// the `router_probe` tool can route messages through the production
    /// engine inside benchmark cells (harness feature `"router_probe"`) or any
    /// wired run. `None` when `[brain_router]` is disabled.
    pub router_probe: Option<Arc<dyn shared::brain_router::RouterProbeBroker>>,
    pub tools: Arc<ToolCatalog>,
    pub consult: Option<Arc<dyn tools::ConsultBroker>>,
    pub benchmark: Option<Arc<dyn tools::BenchmarkQueryBroker>>,
    /// Optional benchmark-control broker (create/run/observe/cancel). Armed
    /// when `[benchmark_control] enabled` (default); threaded into
    /// `RunBindings` so the `benchmark_control` (mutation) and `benchmark_inspect`
    /// (read) tools reach the runtime impl that delegates to `BenchmarkService`.
    pub benchmark_control: Option<Arc<dyn tools::BenchmarkControlBroker>>,
    pub swarm: Arc<SwarmFactory>,
    /// Live MCP server clients for this generation ([`mcp::McpServerRuntime`]
    /// — one per configured server, connected or failed). Dropped with the
    /// generation, so an `npx`/`uvx` server never outlives the config that
    /// spawned it (ADR-002 consequence).
    pub mcp_servers: Vec<mcp::McpServerRuntime>,
}

impl std::fmt::Debug for RuntimeGeneration {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RuntimeGeneration")
            .field("id", &self.id)
            .field("config", &self.config)
            .field("mcp_servers", &self.mcp_servers.len())
            .finish()
    }
}

#[derive(Debug, Clone)]
pub enum RuntimeMode {
    Gateway,
    Embedded,
}

#[derive(Debug, Clone)]
pub enum ConfigEdit {
    /// Replace the live config and persist it as canonical TOML. Every
    /// settings PATCH route lands here.
    Replace(Config),
    /// Replace the live config whose exact text is ALREADY on disk — the
    /// operator or an agent edited the file itself. Nothing is rewritten, so
    /// comments, ordering, and formatting survive the reload.
    ApplyPersisted { config: Config, bytes: Vec<u8> },
    /// Prepare and validate text before replacing the primary file.
    WriteText { config: Config, bytes: Vec<u8> },
    /// Merge command approval settings into the latest generation under the reload lock.
    CommandApprovals {
        allow: Option<Vec<String>>,
        deny: Option<Vec<String>>,
        add: Option<String>,
    },
}

#[derive(Debug, Clone, Copy)]
pub struct ReloadReceipt {
    pub previous_generation_id: u64,
    pub generation_id: u64,
}

/// Handle for an explicitly embedded benchmark run. Runtime owns the
/// scheduler and cancellation registry; CLI adapters only render progress and
/// await this handle.
pub struct BenchmarkExecutionHandle {
    run_id: String,
    scheduler: benchmarks::BenchmarkScheduler,
    join: tokio::task::JoinHandle<anyhow::Result<()>>,
}

#[derive(Clone, Debug)]
pub struct BenchmarkCancellation {
    run_id: String,
    scheduler: benchmarks::BenchmarkScheduler,
}

impl std::fmt::Debug for BenchmarkExecutionHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BenchmarkExecutionHandle")
            .field("run_id", &self.run_id)
            .finish_non_exhaustive()
    }
}

impl BenchmarkExecutionHandle {
    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    pub fn is_finished(&self) -> bool {
        self.join.is_finished()
    }

    pub async fn cancel(&self) -> bool {
        self.scheduler.cancel(&self.run_id).await
    }

    pub fn cancellation(&self) -> BenchmarkCancellation {
        BenchmarkCancellation {
            run_id: self.run_id.clone(),
            scheduler: self.scheduler.clone(),
        }
    }

    pub async fn join(self) -> std::result::Result<anyhow::Result<()>, tokio::task::JoinError> {
        self.join.await
    }
}

impl BenchmarkCancellation {
    pub async fn cancel(&self) -> bool {
        self.scheduler.cancel(&self.run_id).await
    }
}

pub(crate) struct RuntimeInner {
    pub(crate) store: Arc<Store>,
    pub(crate) services: RuntimeServices,
    pub(crate) generation: ArcSwap<RuntimeGeneration>,
    pub(crate) events: Arc<dyn EventHub>,
    pub(crate) runs: Arc<HostRunSupervisor>,
    workers: Arc<RuntimeWorkers>,
    pub(crate) reload_lock: Mutex<()>,
    pub(crate) config_path: Option<PathBuf>,
    /// The bytes of `config.toml` as of the last applied generation.
    ///
    /// The gateway's file watcher (`gateway::config_watch`) compares a change
    /// against this: equal bytes mean "this is the write my own reload just
    /// produced", so an edit is applied once instead of looping. Written under
    /// the reload lock only, so a concurrent reload cannot leave it stale.
    pub(crate) config_file_bytes: std::sync::Mutex<Option<Arc<[u8]>>>,
    /// The `provider_setup` broker. The generation that registers the tool is
    /// built before the runtime handle exists, so the slot is filled right
    /// after construction; the tool reads it lazily at execute time and a
    /// generation built by a reload receives the installed broker directly.
    pub(crate) provider_setup:
        Arc<std::sync::OnceLock<Arc<dyn tools::provider_setup::ProviderSetupBroker>>>,
    /// The compaction slots currently claimed, one per session.
    ///
    /// Scoped to THIS runtime rather than the process: a session id is only
    /// unique within the memory DB that owns it, so two runtimes in one
    /// process (a test per runtime, an in-process benchmark cell) would
    /// otherwise share a slot and refuse each other's compaction.
    ///
    /// A synchronous mutex on purpose: the claim is a set insert held for
    /// microseconds and never across an `await`, and it has to be releasable
    /// from `Drop` — which an async lock cannot be.
    compaction_slots: std::sync::Mutex<std::collections::HashSet<String>>,
}

impl RuntimeInner {
    fn record_applied_config(&self, path: &std::path::Path, bytes: Vec<u8>) {
        if let Err(error) = config::save_recovery_snapshot(path, &bytes) {
            tracing::warn!(%error, "Could not refresh the last-known-good config snapshot");
        }
        let mut slot = self
            .config_file_bytes
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *slot = Some(Arc::from(bytes));
    }
}

struct RuntimeWorkers {
    cancellation: CancellationToken,
    scheduler: Mutex<Option<benchmarks::BenchmarkScheduler>>,
    work_driver: Mutex<Option<Arc<dyn WorkDriver>>>,
    tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    started: AtomicBool,
    /// The most recent retention sweep's report (the retention worker writes
    /// it after every pass; `GET /api/v1/memory-settings` reads it).
    last_retention_sweep: Arc<tokio::sync::RwLock<Option<crate::retention::RetentionReport>>>,
}

impl std::fmt::Debug for RuntimeWorkers {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RuntimeWorkers")
            .field("started", &self.started.load(Ordering::Acquire))
            .finish_non_exhaustive()
    }
}

impl RuntimeWorkers {
    fn new() -> Self {
        Self {
            cancellation: CancellationToken::new(),
            scheduler: Mutex::new(None),
            work_driver: Mutex::new(None),
            tasks: Mutex::new(Vec::new()),
            started: AtomicBool::new(false),
            last_retention_sweep: Arc::new(tokio::sync::RwLock::new(None)),
        }
    }

    async fn drain(&self, timeout: std::time::Duration) {
        self.cancellation.cancel();
        let tasks = std::mem::take(&mut *self.tasks.lock().await);
        let deadline = tokio::time::Instant::now() + timeout;
        for task in tasks {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                tracing::warn!("runtime workers did not stop before shutdown timeout");
                break;
            }
            if tokio::time::timeout(remaining, task).await.is_err() {
                tracing::warn!("runtime workers did not stop before shutdown timeout");
                break;
            }
        }
    }
}

/// The single transport-neutral application boundary for OxAgent.
#[derive(Clone)]
pub struct OxAgentRuntime {
    inner: Arc<RuntimeInner>,
}

impl std::fmt::Debug for OxAgentRuntime {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OxAgentRuntime")
            .finish_non_exhaustive()
    }
}

pub struct RuntimeBuilder {
    config: Config,
    store: Arc<Store>,
    config_path: Option<PathBuf>,
    agent_override: Option<Arc<AgentPool>>,
    catalog_already_resolved: bool,
}

impl RuntimeBuilder {
    pub fn from_config_and_store(config: Config, store: Arc<Store>) -> Self {
        Self {
            config,
            store,
            config_path: None,
            agent_override: None,
            catalog_already_resolved: false,
        }
    }

    pub async fn new(config: Config) -> Result<Self> {
        if config.multi_agent.catalog_version.is_some() && !config.resolved_memory_path().is_file()
        {
            return Err(shared::error::Error::Config(
                "The configured SQLite provider catalog is missing".into(),
            ));
        }
        let store = Store::open_sqlite(config.resolved_memory_path()).await?;
        Ok(Self::from_config_and_store(config, store))
    }

    pub fn with_config_path(mut self, config_path: PathBuf) -> Self {
        self.config_path = Some(config_path);
        self
    }

    pub fn with_agent_pool(mut self, agents: Arc<AgentPool>) -> Self {
        self.agent_override = Some(agents);
        self
    }

    /// Use a resolved catalog with invocation-local overrides, without writing it back.
    pub fn with_resolved_catalog(mut self) -> Self {
        self.catalog_already_resolved = true;
        self
    }

    pub async fn build(self) -> Result<OxAgentRuntime> {
        // Hydrate provider connections + profiles from SQLite into the
        // in-memory Config before validation. The TOML file is the source for
        // non-provider settings; providers/connections are SQLite-backed
        // (schema v28). On first run, existing TOML provider blocks are
        // imported into SQLite once, then SQLite is authoritative.
        let mut config = self.config;
        let store = self.store;
        let config_path = self.config_path;
        let agent_override = self.agent_override;
        if !self.catalog_already_resolved {
            crate::hydrate_providers(&mut config, &store).await?;
        }
        config.validate()?;
        let config = Arc::new(config);
        let events: Arc<dyn EventHub> = Arc::new(BroadcastEventHub::default());
        let runs = Arc::new(HostRunSupervisor::new());
        let provider_setup = Arc::new(std::sync::OnceLock::new());
        let generation = build_generation(
            1,
            Arc::clone(&config),
            &store,
            Arc::clone(&events),
            Arc::clone(&runs) as Arc<dyn RunSupervisor>,
            agent_override,
            Arc::clone(&provider_setup),
        )
        .await?;
        let inner = Arc::new(RuntimeInner {
            services: RuntimeServices::new(Arc::clone(&store), Arc::clone(&generation.config)),
            store,
            generation: ArcSwap::from_pointee(generation),
            events,
            runs,
            workers: Arc::new(RuntimeWorkers::new()),
            reload_lock: Mutex::new(()),
            config_path,
            config_file_bytes: std::sync::Mutex::new(None),
            provider_setup: Arc::clone(&provider_setup),
            compaction_slots: std::sync::Mutex::new(std::collections::HashSet::new()),
        });
        let runtime = OxAgentRuntime { inner };
        // The provider-setup broker needs a live runtime handle for its reload,
        // and the generation that registers the `provider_setup` tool has to be
        // built first — so the slot is filled here. First writer wins: a
        // second attempt would only be a racing builder, whose tool then sees
        // the same broker.
        let _ = provider_setup.set(crate::provider_setup::Broker::for_runtime(&runtime.inner));
        runtime.set_work_driver(runtime.work_driver()).await;
        Ok(runtime)
    }
}

impl OxAgentRuntime {
    pub fn store(&self) -> &Arc<Store> {
        &self.inner.store
    }

    /// The most recent retention sweep's report, for the operator surfaces
    /// (`GET /api/v1/memory-settings`). `None` until the first sweep runs.
    pub async fn last_retention_sweep(&self) -> Option<crate::retention::RetentionReport> {
        self.inner.workers.last_retention_sweep.read().await.clone()
    }

    pub async fn record_last_sweep(&self, report: crate::retention::RetentionReport) {
        *self.inner.workers.last_retention_sweep.write().await = Some(report);
    }

    pub fn services(&self) -> &RuntimeServices {
        &self.inner.services
    }

    pub fn sessions(&self) -> &crate::services::SessionService {
        self.inner.services.sessions()
    }

    pub fn providers(&self) -> &crate::services::ProviderService {
        self.inner.services.providers()
    }

    pub fn prompts(&self) -> &crate::services::PromptService {
        self.inner.services.prompts()
    }

    pub fn prompt_drafts(&self) -> &crate::services::PromptDraftService {
        self.inner.services.prompt_drafts()
    }

    pub fn recovery(&self) -> &crate::services::RecoveryService {
        self.inner.services.recovery()
    }

    pub fn benchmarks(&self) -> &crate::services::BenchmarkService {
        self.inner.services.benchmarks()
    }

    pub fn analytics(&self) -> &crate::services::AnalyticsService {
        self.inner.services.analytics()
    }

    pub fn receipts(&self) -> &crate::services::ReceiptService {
        self.inner.services.receipts()
    }

    pub fn approvals(&self) -> &crate::services::ApprovalService {
        self.inner.services.approvals()
    }

    pub fn durable_runs(&self) -> &crate::services::RunService {
        self.inner.services.runs()
    }

    pub fn swarm_presets(&self) -> &crate::services::SwarmPresetsService {
        self.inner.services.swarm_presets()
    }

    pub fn devices(&self) -> &crate::services::DeviceService {
        self.inner.services.devices()
    }

    pub fn push_subscriptions(&self) -> &crate::services::PushSubscriptionService {
        self.inner.services.push_subscriptions()
    }

    pub fn generation(&self) -> Arc<RuntimeGeneration> {
        self.inner.generation.load_full()
    }

    /// The runtime's shared inner handle, for the in-crate brokers that need
    /// reload reach (the `provider_setup` broker is built from it).
    #[cfg(test)]
    pub(crate) fn inner_handle(&self) -> &Arc<RuntimeInner> {
        &self.inner
    }

    /// The per-runtime compaction slot registry: which sessions have a
    /// compaction running right now. `pub(crate)` because the slash surface
    /// owns the claim and the release, and no transport reads it directly.
    pub(crate) fn compaction_slots(&self) -> &std::sync::Mutex<std::collections::HashSet<String>> {
        &self.inner.compaction_slots
    }

    /// The MCP server catalog: every configured server merged with its live
    /// build-time state (`crates/runtime/src/mcp_bridge.rs`). The gateway's
    /// MCP read surface routes through here — the gateway crate never touches
    /// the mcp crate directly.
    pub fn mcp_server_catalog(&self) -> Vec<crate::mcp_bridge::McpServerCatalogEntry> {
        let generation = self.generation();
        crate::mcp_bridge::server_catalog(&generation.config.mcp, &generation.mcp_servers)
    }

    pub fn events(&self) -> &Arc<dyn EventHub> {
        &self.inner.events
    }

    pub fn runs(&self) -> &Arc<HostRunSupervisor> {
        &self.inner.runs
    }

    /// Install the host's scheduled/checklist domain driver before starting
    /// the runtime. The runtime owns the resulting task and its shutdown.
    pub async fn set_work_driver(&self, driver: Arc<dyn WorkDriver>) {
        *self.inner.workers.work_driver.lock().await = Some(driver);
    }

    pub fn work_driver(&self) -> Arc<dyn WorkDriver> {
        crate::session_work::driver(self.clone())
    }

    /// Plan (or replan) a session's work state: interpret the goal/inbox into
    /// a checklist via the planning prompt. The worker tick calls this
    /// internally when a pending inbox item has no checklist yet.
    pub async fn refresh_work(
        &self,
        session_id: &str,
        auto_run_override: Option<bool>,
    ) -> Result<memory::SessionWorkState> {
        crate::session_work::refresh(self, session_id, auto_run_override).await
    }

    pub async fn work_tick(&self) -> Result<()> {
        crate::session_work::tick(self).await
    }

    /// The operator-stop contract for scheduled session work: park the
    /// session's worker so a stop holds against the next pending checklist
    /// item and the next schedule tick. See
    /// [`session_work::park_for_operator_stop`].
    pub async fn park_work_for_operator_stop(&self, session_id: &str) -> Result<bool> {
        crate::session_work::park_for_operator_stop(self, session_id).await
    }

    pub async fn execute_work_item(&self, session_id: &str, item_id: &str) {
        crate::session_work::execute(self.clone(), session_id.to_string(), item_id.to_string())
            .await;
    }

    pub(crate) async fn next_work_delay(&self) -> Result<std::time::Duration> {
        crate::session_work::next_delay(self).await
    }

    pub async fn recover_startup(&self) -> Result<crate::StartupRecoveryReport> {
        crate::recovery::recover_startup(Arc::clone(&self.inner.store), &git::worktrees_root())
            .await
    }

    pub async fn start(&self, mode: RuntimeMode) -> Result<RuntimeGuard> {
        if !matches!(mode, RuntimeMode::Gateway)
            || self.inner.workers.started.swap(true, Ordering::AcqRel)
        {
            return Ok(RuntimeGuard::new(0));
        }

        let scheduler = benchmarks::BenchmarkScheduler::new(
            self.generation()
                .config
                .gateway
                .runtime
                .effective()
                .benchmark_max_concurrency,
        );
        *self.inner.workers.scheduler.lock().await = Some(scheduler.clone());

        let runtime = self.clone();
        let cancellation = self.inner.workers.cancellation.clone();
        let worker_cancellation = cancellation.clone();
        let in_flight = Arc::new(tokio::sync::Mutex::new(HashSet::new()));
        let task = tokio::spawn(async move {
            loop {
                let _ = runtime
                    .drain_benchmark_queue_once(Arc::clone(&in_flight))
                    .await;
                tokio::select! {
                    _ = worker_cancellation.cancelled() => break,
                    _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {}
                }
            }
        });
        self.inner.workers.tasks.lock().await.push(task);

        // The zombie reaper: finalize agent runs whose driving task died while
        // the process lived on (startup recovery only covers restarts). Runs
        // on the same shutdown token as the other workers.
        let reaper_runtime = self.clone();
        let reaper_cancellation = cancellation.clone();
        let reaper_supervisor =
            Arc::clone(self.runs()) as Arc<dyn shared::supervisor::RunSupervisor>;
        let task = tokio::spawn(async move {
            crate::recovery::run_zombie_reaper(
                Arc::clone(reaper_runtime.store()),
                reaper_supervisor,
                reaper_cancellation,
            )
            .await;
        });
        self.inner.workers.tasks.lock().await.push(task);

        // The retention sweeper: age-based retention ([memory.retention]) —
        // one sweep at startup, then on the configured interval (default
        // daily), re-reading the live config each pass so a settings PATCH
        // re-scopes without a restart.
        let retention_runtime = self.clone();
        let retention_cancellation = cancellation.clone();
        let task = tokio::spawn(async move {
            crate::retention::run_retention_worker(retention_runtime, retention_cancellation).await;
        });
        self.inner.workers.tasks.lock().await.push(task);

        // The goal drain driver ([goal] continuation_enabled): keeps active
        // session goals working — accounting, verification, bounded
        // continuation — as an ordinary worker on the same shutdown token.
        if let Some(task) = crate::goal_drain::spawn(self, cancellation.clone()) {
            self.inner.workers.tasks.lock().await.push(task);
        }

        let work_driver = self.inner.workers.work_driver.lock().await.clone();
        if let Some(work_driver) = work_driver {
            let worker_cancellation = self.inner.workers.cancellation.clone();
            let task = tokio::spawn(async move {
                loop {
                    if let Err(error) = work_driver.tick().await {
                        if error.is_task_join_cancellation() {
                            // The tick's spawn_blocking join lost its task to
                            // the shutdown cancellation — the race, not a
                            // store failure. The next select iteration ends
                            // the loop.
                            tracing::debug!(%error, "scheduled/checklist worker tick cancelled by shutdown");
                        } else {
                            tracing::warn!(%error, "scheduled/checklist worker tick failed");
                        }
                    }
                    let delay = work_driver
                        .next_delay()
                        .await
                        .unwrap_or(std::time::Duration::from_secs(60));
                    tokio::select! {
                        _ = worker_cancellation.cancelled() => break,
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
            });
            self.inner.workers.tasks.lock().await.push(task);
        }

        let shutdown = Arc::new(move || cancellation.cancel());
        let worker_count = 1 + usize::from(self.inner.workers.work_driver.lock().await.is_some());
        Ok(RuntimeGuard::new(worker_count).with_shutdown(shutdown))
    }

    /// Drain one pass of the benchmark queue under the runtime's current
    /// scheduler and generation. Hosts use this only for explicit test or
    /// embedded-worker orchestration; gateway production startup uses
    /// [`Self::start`] so the lifecycle remains runtime-owned.
    pub async fn drain_benchmark_queue_once(
        &self,
        in_flight: Arc<tokio::sync::Mutex<HashSet<String>>>,
    ) -> usize {
        let scheduler = {
            let mut guard = self.inner.workers.scheduler.lock().await;
            if let Some(scheduler) = guard.as_ref() {
                scheduler.clone()
            } else {
                let scheduler = benchmarks::BenchmarkScheduler::new(
                    self.generation()
                        .config
                        .gateway
                        .runtime
                        .effective()
                        .benchmark_max_concurrency,
                );
                *guard = Some(scheduler.clone());
                scheduler
            }
        };
        let generation = self.generation();
        let harness = crate::benchmark_run::HarnessSurface {
            swarm: Some(Arc::clone(&generation.swarm)),
            consult: generation.consult.clone(),
            router_probe: generation.router_probe.clone(),
        };
        let pier = Self::pier_config(&generation.config);
        crate::benchmark_run::drain_queued_runs(
            Arc::clone(self.store()),
            scheduler,
            Arc::clone(&generation.agents),
            generation.config.agent.workspace.clone(),
            in_flight,
            Some(Arc::clone(self.runs()) as Arc<dyn RunSupervisor>),
            generation.id,
            Some(harness),
            pier,
        )
        .await
    }

    /// The pier execution config when enabled — `None` keeps every target on
    /// the in-process path (the dispatcher is behavior-identical without it).
    fn pier_config(config: &Config) -> Option<config::PierBenchmarkConfig> {
        let pier = &config.benchmark.pier;
        pier.enabled.then(|| pier.clone())
    }

    /// Cancel a queued or running benchmark owned by the runtime worker.
    pub async fn cancel_benchmark_run(&self, run_id: &str) -> bool {
        let scheduler = self.inner.workers.scheduler.lock().await.clone();
        match scheduler {
            Some(scheduler) => scheduler.cancel(run_id).await,
            None => false,
        }
    }

    pub async fn benchmark_capacity(&self) -> (usize, usize) {
        let max = self
            .generation()
            .config
            .gateway
            .runtime
            .effective()
            .benchmark_max_concurrency;
        let available = match self.inner.workers.scheduler.lock().await.clone() {
            Some(scheduler) => scheduler.available_permits(self.store()).await,
            None => max,
        };
        (max, available)
    }

    /// Start one explicitly embedded benchmark run under runtime ownership.
    /// The generation is pinned before the task is spawned, so a reload cannot
    /// change the provider fleet or tool catalog for an in-flight run.
    pub async fn spawn_benchmark_run(
        &self,
        benchmark: memory::BenchmarkDefinition,
        run: memory::BenchmarkRun,
        targets: Vec<String>,
        temperature: Option<f32>,
    ) -> BenchmarkExecutionHandle {
        let generation = self.generation();
        let scheduler = benchmarks::BenchmarkScheduler::new(
            generation
                .config
                .gateway
                .runtime
                .effective()
                .benchmark_max_concurrency,
        );
        let _ = scheduler.register_cancel(&run.run_id).await;
        let run_id = run.run_id.clone();
        let harness = crate::benchmark_run::HarnessSurface {
            swarm: Some(Arc::clone(&generation.swarm)),
            consult: generation.consult.clone(),
            router_probe: generation.router_probe.clone(),
        };
        let task = crate::benchmark_run::execute_run(
            Arc::clone(&self.inner.store),
            scheduler.clone(),
            Arc::clone(&generation.agents),
            generation.config.agent.workspace.clone(),
            benchmark,
            run,
            targets,
            temperature,
            Some(Arc::clone(self.runs()) as Arc<dyn RunSupervisor>),
            generation.id,
            Some(harness),
            Self::pier_config(&generation.config),
        );
        BenchmarkExecutionHandle {
            run_id,
            scheduler,
            join: tokio::spawn(task),
        }
    }

    pub async fn reload(&self, edit: ConfigEdit) -> Result<ReloadReceipt> {
        reload_generation(&self.inner, edit).await
    }

    /// Record the boot document after successful listener setup, before the watcher starts.
    pub fn record_boot_config(&self, bytes: Vec<u8>) {
        if let Some(path) = &self.inner.config_path {
            self.inner.record_applied_config(path, bytes);
        }
    }

    /// The `config.toml` bytes the live generation was applied from, when the
    /// runtime was given a config path and a reload has happened since.
    ///
    /// The gateway's file watcher compares a change against this so the write
    /// its own reload just produced is not applied a second time.
    pub fn config_file_applied_bytes(&self) -> Option<Arc<[u8]>> {
        let slot = match self.inner.config_file_bytes.lock() {
            Ok(slot) => slot,
            Err(poisoned) => poisoned.into_inner(),
        };
        slot.clone()
    }

    pub async fn shutdown(&self) -> Result<()> {
        // Drain budget (G8): the desktop shell SIGKILLs a SIGTERMed gateway
        // ~8 s after the signal (`GATEWAY_DRAIN_GRACE` in the shell's
        // manager.rs), and the gateway spends up to ~2 s capping its
        // connection drain before this runs. 2 s workers + 4 s runs fits the
        // finalization inside what remains. The common case is far faster —
        // idle workers return immediately and a cancelled run is observed at
        // its next await point; a run that outlasts its grace is finalized
        // by `finalize_at_shutdown` below either way, which is the same
        // terminal state the drain would have landed, just sooner.
        self.inner.workers.drain(SHUTDOWN_WORKER_DRAIN).await;
        let drain = self.inner.runs.drain(SHUTDOWN_RUN_DRAIN).await;
        // Background jobs: a short grace for near-done builds, then group-
        // kill the rest (each recorded `killed` in its registry, reaped
        // notice enqueued). The 1 s fits inside the existing drain window —
        // kills are async and best-effort; the exit never blocks on a reap.
        let reaped_jobs = self
            .inner
            .generation
            .load()
            .agents
            .drain_process_jobs(std::time::Duration::from_secs(1))
            .await;
        if reaped_jobs > 0 {
            tracing::info!(reaped_jobs, "Reaped background jobs at shutdown");
        }
        // Shutdown finalization: the drain cancelled in-flight work and gave
        // it a grace window; whatever survived (a run wedged past its
        // cancellation, an approval stranded `pending`) finalizes NOW, so the
        // durable rows read terminal the moment this process exits — not
        // whenever the next boot's recovery happens to run. Runs regardless
        // of the drain's result; next-boot recovery remains the fallback for
        // exits where no code runs at all.
        match crate::recovery::finalize_at_shutdown(&self.inner.store).await {
            Ok(report)
                if report.agent_runs > 0
                    || report.swarm_runs > 0
                    || report.router_runs > 0
                    || report.orphaned_approvals > 0 =>
            {
                tracing::info!(
                    agent_runs = report.agent_runs,
                    swarm_runs = report.swarm_runs,
                    router_runs = report.router_runs,
                    orphaned_approvals = report.orphaned_approvals,
                    "Finalized active runs at shutdown"
                );
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(
                %error,
                "Shutdown finalization failed; next boot's recovery is the fallback"
            ),
        }
        drain.map(|_| ())
    }
}

/// Resolve the runtime-only user-level instruction file
/// (`AgentLoopConfig::user_instructions_file`, `~/.agents/AGENTS.md`) on the
/// config so the agent loop's workspace brief carries the agents.md user tier
/// — the instruction-file sibling of [`resolve_skill_roots`]. Same lifecycle:
/// a `#[serde(skip)]` field set once per generation when the file exists,
/// cleared by `scoped_benchmark_config` so a scored run never inherits the
/// operator's personal instructions.
fn resolve_user_instructions_file(config: &mut Config) {
    if config.agent.loop_config.user_instructions_file.is_none() {
        config.agent.loop_config.user_instructions_file = default_user_instructions_file();
    }
}

/// Resolve the runtime-only persona scope roots (`persona_user_root`,
/// `persona_bundled_root`) onto the config — the persona sibling of
/// [`resolve_skill_roots`]: the user scope is `<home>/.oxagent/personas`
/// when the directory exists; the bundled scope materializes from the
/// binary into `<config_dir>/personas-bundled/` (write-if-absent, so an
/// operator-edited copy survives). Same lifecycle as the skill roots:
/// `#[serde(skip)]` fields set once per generation, cleared by
/// `scoped_benchmark_config` so a scored run never inherits the operator's
/// persona state.
fn resolve_persona_roots(config: &mut Config) {
    // The user scope is the platform's own personas directory: created on
    // demand and ALWAYS set, so listing and desktop authoring never depend
    // on whether a persona file existed when this generation started.
    if config.agent.loop_config.persona_user_root.is_none() {
        if let Some(home) = dirs::home_dir() {
            let root = home.join(".oxagent").join("personas");
            if let Err(error) = std::fs::create_dir_all(&root) {
                tracing::warn!(%error, "failed to create the user personas directory");
            }
            config.agent.loop_config.persona_user_root = Some(root);
        }
    }
    if config.agent.loop_config.persona_bundled_root.is_none() {
        if let Ok(config_dir) = config::platform_config_dir() {
            let bundled = config_dir.join("personas-bundled");
            if let Err(error) = agent::materialize_bundled_personas(&bundled) {
                tracing::warn!(%error, "failed to materialize bundled personas root");
            }
            config.agent.loop_config.persona_bundled_root = Some(bundled);
        }
    }
}

/// The canonical default resolution rule for the user instruction tier:
/// `~/.agents/AGENTS.md` when it exists (the agents.md ecosystem's cross-repo
/// user tier, sibling of the `~/.agents/skills` user scope). Shared with the
/// store-only briefing preview so the facade and the preview can never
/// disagree on where the user tier lives.
pub(crate) fn default_user_instructions_file() -> Option<std::path::PathBuf> {
    let file = dirs::home_dir()?.join(".agents").join("AGENTS.md");
    file.is_file().then_some(file)
}

/// The consult Big-Brain target: a configured `consult.big_brain_profile`
/// wins while it still names a configured Big Brain; otherwise (unset or
/// dangling) the pool default applies when it is a Big Brain, then the first
/// configured Big Brain alphabetically.
///
/// A dangling reference degrades with a warning instead of failing the
/// reload. Profile roles are editable on the provider surface between
/// reloads and no config surface edits this key, so a hard error here leaves
/// every provider save un-reloadable with no repair path — while the unset
/// resolution is exactly the fallback the operator gets by clearing the key.
fn resolve_preferred_big_brain(config: &Config, big_brains: &[String]) -> Option<String> {
    let default = || {
        config
            .multi_agent
            .default_agent
            .as_deref()
            .filter(|name| big_brains.iter().any(|candidate| candidate == name))
            .map(ToOwned::to_owned)
            .or_else(|| big_brains.first().cloned())
    };
    match config.consult.big_brain_profile.as_deref() {
        Some(profile) if big_brains.iter().any(|candidate| candidate == profile) => {
            Some(profile.to_owned())
        }
        Some(profile) => {
            tracing::warn!(
                profile = %profile,
                "consult.big_brain_profile no longer names a configured Big Brain; consult falls back to the default resolution"
            );
            default()
        }
        None => default(),
    }
}

/// Resolve the runtime-only skill discovery roots (`skills_user_root`,
/// `skills_bundled_root`) on the config so the agent loop, gateway, and CLI
/// discover bundled + user + workspace skills. The user
/// root is `~/.agents/skills` when it exists; the bundled root is materialized
/// from the OxAgent binary into `<config_dir>/oxagent/skills-bundled/`. Both are
/// `#[serde(skip)]` fields cleared by `scoped_benchmark_config`, so benchmarks
/// stay single-scope (isolated workspace only).
///
/// Public because the roots are resolved at runtime, not deserialized: an
/// out-of-process caller that loads a config from disk (the CLI's `skills`
/// command) would otherwise discover against two `None` roots — workspace-only
/// — while telling the operator every scope was checked.
pub fn resolve_skill_roots(config: &mut Config) {
    // Master switch: when `[features] skills` is off, the whole subsystem is
    // inert — `skill_load` is disabled, discovery returns nothing, and `/skill`
    // refuses. Skip root resolution entirely so a disabled deployment never
    // touches the user's `~/.agents/skills` or materializes bundled packages.
    if !config.features.skills {
        if !config.tools.disabled.iter().any(|t| t == "skill_load") {
            config.tools.disabled.push("skill_load".to_string());
        }
        return;
    }
    resolve_skill_roots_in(
        config,
        dirs::home_dir().as_deref(),
        config::platform_config_dir().ok(),
    );
    // Materializing the bundled packages is the only filesystem side effect, so
    // it stays here and the rule above stays pure — a test decides roots
    // against a temp home instead of writing an operator config dir.
    if let Some(bundled_root) = config.agent.loop_config.skills_bundled_root.clone() {
        if let Err(error) = skills::materialize_bundled(&bundled_root) {
            tracing::warn!(%error, "failed to materialize bundled skills root");
        }
    }
}

/// The decision half of [`resolve_skill_roots`]: pick the user and bundled
/// roots from the given directories. `home` `None` ⇒ no user scope;
/// `config_dir` `None` ⇒ no bundled scope. An already-set `skills_user_root`
/// wins — that is how a benchmark (or a pinned deployment) holds discovery to
/// an isolated root.
fn resolve_skill_roots_in(
    config: &mut Config,
    home: Option<&std::path::Path>,
    config_dir: Option<PathBuf>,
) {
    // User scope: ~/.agents/skills (the cross-tool convention). Only set when
    // the directory exists AND the caller hasn't already pinned a root (tests
    // pin to `None` for hermetic isolation). A missing root yields an empty
    // scope either way.
    if config.agent.loop_config.skills_user_root.is_none() {
        if let Some(user_root) = home
            .map(|home| home.join(skills::USER_SKILLS_PATH))
            .filter(|user_root| user_root.is_dir())
        {
            config.agent.loop_config.skills_user_root = Some(user_root);
        }
    }
    // Bundled scope: the directory the OxAgent binary materializes into.
    if let Some(config_dir) = config_dir {
        config.agent.loop_config.skills_bundled_root = Some(config_dir.join("skills-bundled"));
    }
}

/// Map an approval policy onto the exact string vocabulary the swarm
/// orchestrator parses (`run_child` matches "prompt"/"unattended", else
/// workspace) — the same words the launch request and PATCH routes carry.
fn approval_policy_string(policy: config::ApprovalPolicy) -> String {
    match policy {
        config::ApprovalPolicy::Prompt => "prompt",
        config::ApprovalPolicy::Workspace => "workspace",
        config::ApprovalPolicy::Unattended => "unattended",
    }
    .to_string()
}

/// Whether a tool name is in `tools.disabled`. Builtins are filtered inside
/// `register_builtins`; the domain-registered tools check the same list here
/// so the scoped-child allowlist path (benchmark/swarm/consult children)
/// can hold a domain tool out of the catalog entirely — the per-session
/// domain gate then admits what remains (the scoped configs set the gate
/// off, making the registered set exactly the allowlist).
fn tool_disabled(config: &config::Config, name: &str) -> bool {
    config
        .tools
        .disabled
        .iter()
        .any(|disabled| disabled == name)
}

/// Register the native repo-index family (`repo_context` / `repo_symbols` /
/// `repo_map`): read-only ranked retrieval over an incremental SQLite/FTS5
/// index of the session's git workspace, built lazily on first call. A named
/// function so the two independent off-switches stay one code path: the
/// `[agent.loop] repo_index` flag (applied inside the factory) and
/// `tools.disabled` per name (applied here). Per-session git-workspace
/// conditioning happens later, at run start, in the runner's surface gate — a
/// non-repo session never sees these schemas.
fn register_repo_index_tools(
    builder: tools::ToolCatalogBuilder,
    config: &Arc<Config>,
) -> tools::ToolCatalogBuilder {
    let mut builder = builder;
    for tool in tools::repo_index_tools(config) {
        if tool_disabled(config, tool.name()) {
            continue;
        }
        builder = builder.register_dyn(tool);
    }
    builder
}

/// Rebuild the live generation from a replaced config snapshot.
///
/// Settings edits and provider registration share generation preparation,
/// publication, and the reload lock, but provider registration never saves TOML.
///
/// After a successful swap the file's bytes are recorded
/// (`RuntimeInner::config_file_bytes`), so the gateway's watcher can tell its
/// own write from an outside edit and apply each change once.
pub(crate) async fn reload_generation(
    inner: &Arc<RuntimeInner>,
    edit: ConfigEdit,
) -> Result<ReloadReceipt> {
    let _guard = inner.reload_lock.lock().await;
    let current = inner.generation.load_full();
    let (mut config, text) = match edit {
        ConfigEdit::Replace(config) => (config, None),
        // The file already holds this exact text: rewriting it would strip the
        // comments and formatting the operator (or an agent) just wrote.
        ConfigEdit::ApplyPersisted { config, bytes } => (config, Some((bytes, false))),
        ConfigEdit::WriteText { config, bytes } => (config, Some((bytes, true))),
        ConfigEdit::CommandApprovals { allow, deny, add } => {
            let mut config = (*current.config).clone();
            if let Some(allow) = allow {
                config.security.approved_command_prefixes = allow;
            }
            if let Some(deny) = deny {
                config.security.denied_command_prefixes = deny;
            }
            if let Some(prefix) = add {
                if !config.security.approved_command_prefixes.contains(&prefix) {
                    config.security.approved_command_prefixes.push(prefix);
                }
            }
            (config, None)
        }
    };
    if config.multi_agent.catalog_version != current.config.multi_agent.catalog_version {
        return Err(shared::error::Error::Config(
            "Provider storage changes require an offline migration and restart".into(),
        ));
    }
    if config.multi_agent.catalog_version.is_some()
        && config.resolved_memory_path() != current.config.resolved_memory_path()
    {
        return Err(shared::error::Error::Config(
            "The SQLite catalog path cannot change during a reload".into(),
        ));
    }
    // Re-hydrate providers from SQLite: the passed config carries non-provider
    // settings (gateway/agent/loop/security/etc.); provider connections +
    // profiles are SQLite-authoritative. This keeps the in-memory Config the
    // single validated source of truth regardless of which path mutated state.
    crate::hydrate_providers(&mut config, &inner.store).await?;
    let candidate = prepare_generation(inner, current.id + 1, config.clone()).await?;
    let applied = if let Some(path) = &inner.config_path {
        if let Some((bytes, write)) = text {
            if write {
                config::write_private_config(path, &bytes)?;
            } else if std::fs::read(path)?.as_slice() != bytes {
                return Err(shared::error::Error::Config(
                    "Config changed during reload".into(),
                ));
            }
            Some((path, bytes))
        } else {
            let bytes = config.save_to_path_with_bytes(path)?;
            Some((path, bytes))
        }
    } else {
        None
    };
    let receipt = activate_generation(inner, candidate);
    if let Some((path, bytes)) = applied {
        inner.record_applied_config(path, bytes);
    }
    Ok(receipt)
}

pub(crate) async fn prepare_generation(
    inner: &RuntimeInner,
    id: u64,
    config: Config,
) -> Result<RuntimeGeneration> {
    config.validate()?;
    build_generation(
        id,
        Arc::new(config),
        &inner.store,
        Arc::clone(&inner.events),
        Arc::clone(&inner.runs) as Arc<dyn RunSupervisor>,
        None,
        Arc::clone(&inner.provider_setup),
    )
    .await
}

/// Publish a prepared generation. Callers hold the reload lock across
/// preparation, persistence and publication.
pub(crate) fn activate_generation(
    inner: &RuntimeInner,
    candidate: RuntimeGeneration,
) -> ReloadReceipt {
    let generation_id = candidate.id;
    let previous_generation_id = inner.generation.load().id;
    inner.generation.store(Arc::new(candidate));
    inner
        .services
        .replace_config(Arc::clone(&inner.generation.load().config));
    ReloadReceipt {
        previous_generation_id,
        generation_id,
    }
}

async fn build_generation(
    id: u64,
    config: Arc<Config>,
    store: &Arc<Store>,
    events: Arc<dyn EventHub>,
    supervisor: Arc<dyn RunSupervisor>,
    agent_override: Option<Arc<AgentPool>>,
    provider_setup: Arc<std::sync::OnceLock<Arc<dyn tools::provider_setup::ProviderSetupBroker>>>,
) -> Result<RuntimeGeneration> {
    // Resolve the multi-scope skill discovery roots once
    // per generation so the agent loop, gateway, and CLI agree on where bundled
    // and user skills live. The runtime-resolved roots are runtime-only fields
    // (`#[serde(skip)]`) — never set from TOML — and benchmarks clear them in
    // `scoped_benchmark_config` so isolated fixtures never pick up the
    // operator's personal or bundled skills.
    let config = {
        let mut mutable = (*config).clone();
        resolve_skill_roots(&mut mutable);
        resolve_user_instructions_file(&mut mutable);
        resolve_persona_roots(&mut mutable);
        Arc::new(mutable)
    };
    let mut big_brains = config
        .multi_agent
        .agents
        .iter()
        // An archived profile is a retired upstream: it cannot plan, answer
        // consults, or join any roster — the same rule the router fallback
        // and the grug fleet ids apply.
        .filter(|(_, profile)| !profile.archived && profile.role == llm_providers::AgentRole::Big)
        .map(|(name, _)| name.clone())
        .collect::<Vec<_>>();
    big_brains.sort();
    let preferred_big_brain = resolve_preferred_big_brain(&config, &big_brains);
    let small_brain_agents = config
        .multi_agent
        .agents
        .iter()
        .filter(|(_, profile)| !profile.archived && profile.role == llm_providers::AgentRole::Small)
        .map(|(name, _)| name.clone())
        .collect::<HashSet<_>>();
    let mut tool_builder = ToolCatalogBuilder::new().register_builtins(&config.tools);
    // Model-facing context-management tools: the agent reads
    // its live token budget (`get_context_remaining`) and can request a
    // compaction of its own history (`compact_context`). Gated by
    // `[agent.loop] context_tools` (default on).
    if config.agent.loop_config.context_tools {
        for tool in agent::context_tools::context_tools() {
            tool_builder = tool_builder.register_dyn(tool);
        }
    }
    // Session-recall tool: the agent keyword-
    // searches its own past sessions or loads a session excerpt from the
    // shared store. Pure read. Gated by `[features] recall` AND
    // `[agent.loop] recall_tool` (both default on). Domain-gated per session;
    // `tools.disabled` (the scoped-child allowlist path) also holds it out.
    if config.agent.loop_config.recall_tool && !tool_disabled(&config, "recall_sessions") {
        for tool in agent::recall_tools::recall_tools(Arc::clone(store)) {
            tool_builder = tool_builder.register_dyn(tool);
        }
    }
    // Memory-query tool: one read-only SQL statement or a curated rollup over
    // this instance's own store. `memory::query_readonly` opens the database
    // READ_ONLY and admits a single SELECT/WITH, so this is the agent's
    // analytics surface without a path into the masked state directory —
    // `sqlite3 <memory.db>` stays refused. `tools.disabled` (the scoped-child
    // allowlist path) also holds it out.
    if !tool_disabled(&config, "memory_query") {
        for tool in agent::memory_query_tools::memory_query_tools(Arc::clone(store)) {
            tool_builder = tool_builder.register_dyn(tool);
        }
    }
    // Goal-read tool: the model inspects its
    // session goal's objective, lifecycle status, budget usage, and latest
    // verification. Pure read (plan-readonly set) — the goal stays
    // operator-owned. Gated by `[goal] enabled` (default on);
    // `tools.disabled` (the scoped-child allowlist path) also holds it out.
    if config.goal.enabled && !tool_disabled(&config, "goal_read") {
        for tool in agent::goal_tools::goal_tools(Arc::clone(store)) {
            tool_builder = tool_builder.register_dyn(tool);
        }
    }
    // Canvas tool: the agent opens surfaces in the
    // desktop Canvas panel for the operator — a loopback browser tab, a
    // generated self-contained HTML doc, or a workspace file artifact.
    // Display-class (plan-mode permitted). Gated by `[canvas] enabled` AND
    // `[agent.loop] canvas_tool` (both default on). Domain-gated per session;
    // `tools.disabled` (the scoped-child allowlist path) also holds it out.
    if config.canvas.enabled
        && config.agent.loop_config.canvas_tool
        && !tool_disabled(&config, "canvas")
    {
        for tool in agent::canvas_tools::canvas_tools(Arc::clone(store), Arc::clone(&config)) {
            tool_builder = tool_builder.register_dyn(tool);
        }
    }
    // Model-driven file-summarization tool: the
    // agent distills files/directories with a one-shot provider call instead
    // of reading them all into the transcript. Gated by `[features] summarize`
    // AND `[agent.loop] summarize_tool` (both default on). Domain-gated per
    // session; `tools.disabled` (the scoped-child allowlist path) also holds
    // it out.
    if config.agent.loop_config.summarize_tool && !tool_disabled(&config, "summarize_paths") {
        for tool in agent::summarize_tools::summarize_tools(Arc::clone(&config)) {
            tool_builder = tool_builder.register_dyn(tool);
        }
    }
    // Workspace checkpoint tools: the agent pins the
    // workspace into a shadow git repo before risky mutations and rewinds it
    // on failure. Gated by `[agent.loop] checkpoint_tools` (default on).
    if config.agent.loop_config.checkpoint_tools {
        for tool in agent::checkpoint_tools::checkpoint_tools() {
            tool_builder = tool_builder.register_dyn(tool);
        }
    }
    // Project-memory tool:
    // the agent curates a durable memory file injected into every context
    // build. Gated by `[agent.loop] project_memory` (default on).
    if config.agent.loop_config.project_memory {
        for tool in agent::project_memory_tools::project_memory_tools() {
            tool_builder = tool_builder.register_dyn(tool);
        }
    }
    // `provider_setup` — register a model server that runs on this machine as
    // a provider profile. The one provider mutation an agent may perform: its
    // file tools are closed against the operator's credential state, so a
    // local endpoint is added through the runtime's provider service instead,
    // and `shared::local_provider` holds it to loopback with no key. Domain
    // tool (keyword admission); `tools.disabled` also holds it out.
    if !tool_disabled(&config, "provider_setup") {
        tool_builder = tool_builder.register_dyn(std::sync::Arc::new(
            tools::provider_setup::ProviderSetupTool::from_slot(Arc::clone(&provider_setup)),
        ));
    }
    // Swarm tools: gated by `[swarm] enabled` (default on) — the single
    // off-switch for Grug Swarm.
    if config.swarm.enabled {
        for tool in swarm::swarm_tools(config.swarm.child_channel) {
            tool_builder = tool_builder.register_dyn(tool);
        }
        // The Grug Agents tool (P0): armed whenever any agent profile is
        // configured — the roster cascade guarantees an effective roster for
        // every such config (composer picks → smalls → all profiles), the
        // same condition `SwarmFactory::for_chat_run` binds the orchestrator
        // under, so the schema never ships as a dead surface. Core-class:
        // the session gates never hold it out, so the model judges when to
        // delegate from the tool's own when-to-use description.
        if !config.multi_agent.agents.is_empty() {
            // P2 type catalog: the built-ins plus the config `[grug_agents
            // .named]` definitions, name-sorted (workspace/user file
            // definitions resolve per session at call time and are listed
            // in the resolver's error/roster surfaces). The schema's
            // `agent` description enumerates them so the model can aim at
            // a type deliberately.
            let mut type_catalog: Vec<(String, String)> = swarm::built_in_agent_types()
                .iter()
                .map(|agent_type| (agent_type.name.clone(), agent_type.description.clone()))
                .collect();
            for (name, def) in &config.grug_agents.named {
                type_catalog.push((name.clone(), def.description.clone()));
            }
            type_catalog.sort();
            type_catalog.dedup();
            for tool in swarm::grug_agent_tools(type_catalog) {
                tool_builder = tool_builder.register_dyn(tool);
            }
        }
    }
    if config.consult.enabled && !big_brains.is_empty() && !small_brain_agents.is_empty() {
        // The reachable-Bigs enumeration (P1): the consult tool's `target`
        // description lists the configured Bigs, name-sorted, so the Small
        // Brain picks a target deliberately; the broker validates the
        // call-time value against the live set.
        let mut reachable_bigs = big_brains.to_vec();
        reachable_bigs.sort();
        for tool in consult::consult_tools(reachable_bigs) {
            tool_builder = tool_builder.register_dyn(tool);
        }
    }
    // The router_probe tool is armed whenever [brain_router] is enabled. Like
    // benchmark_query it needs no Big/Small-Brain pair — the probe is a pure
    // read over the live engine; a run without a wired broker gets a clear
    // "not available" tool error. Domain-gated per session; `tools.disabled`
    // (the scoped-child allowlist path) also holds it out.
    if config.brain_router.enabled && !tool_disabled(&config, "router_probe") {
        for tool in tools::router_probe_tools() {
            tool_builder = tool_builder.register_dyn(tool);
        }
    }
    // The benchmark_query tool is armed whenever [benchmark_query] is enabled
    // (default). Unlike consult/swarm it doesn't require a Big/Small-Brain pair
    // — any agent can query the benchmark DB, since the broker is a pure read.
    // Domain-gated per session; `tools.disabled` (the scoped-child allowlist
    // path) also holds it out.
    if config.benchmark_query.enabled && !tool_disabled(&config, "benchmark_query") {
        for tool in bench_query::benchmark_tools() {
            tool_builder = tool_builder.register_dyn(tool);
        }
    }
    // The benchmark_control (mutation) + benchmark_inspect (read) tools are
    // armed whenever [benchmark_control] is enabled (default). The broker
    // delegates to the same `BenchmarkService` the gateway's /api/v1/benchmarks*
    // routes and the `oxagent benchmark` CLI call, so the surfaces can't drift.
    // Like benchmark_query it needs no Big/Small-Brain pair — any agent can
    // drive the benchmark lifecycle. The broker impl lives in this crate
    // (runtime) because it needs BenchmarkService + the live AgentPool.
    // Domain-gated per session; `tools.disabled` (the scoped-child allowlist
    // path) also holds them out.
    if config.benchmark_control.enabled
        && !tool_disabled(&config, "benchmark_control")
        && !tool_disabled(&config, "benchmark_inspect")
    {
        for tool in tools::benchmark_control::benchmark_control_tools() {
            tool_builder = tool_builder.register_dyn(tool);
        }
    }
    // `web_search` — query the web and get ranked results back (DuckDuckGo
    // keyless default; provider trait ready for Tavily/Brave/Exa). Parity
    // gap-closer — every other active harness ships a search tool. Gated by
    // `[web_search] enabled` (default on).
    if config.web_search.enabled {
        for tool in agent::web_search_tools::web_search_tools(Arc::clone(&config)) {
            tool_builder = tool_builder.register_dyn(tool);
        }
    }
    // The native repo-index family: see `register_repo_index_tools` for the
    // flag and `tools.disabled` semantics.
    tool_builder = register_repo_index_tools(tool_builder, &config);
    // `question` — ask the operator a clarifying question and block on the
    // answer, routed through the same approval broker as shell/plan.
    // Gated by `[features] question` (default on).
    if config.features.question {
        for tool in agent::question_tools::question_tools(&config) {
            tool_builder = tool_builder.register_dyn(tool);
        }
    }
    // MCP servers: operator-configured external tool providers (`[mcp]` in
    // config.toml). Best-effort by contract — a server that fails to start is
    // recorded in the generation's status catalog (`mcp_server_catalog`) and
    // its tools are simply absent; it never rejects the generation. Tools
    // register under the `mcp__<server>__<tool>` namespace;
    // `tools.disabled` holds individual names out like any other tool.
    let mcp_servers = if config.mcp.enabled {
        mcp::spawn_best_effort(crate::mcp_bridge::server_specs(
            &config.mcp,
            std::path::Path::new(&config.agent.workspace),
        ))
        .await
    } else {
        Vec::new()
    };
    for server in &mcp_servers {
        for tool in mcp::wrap_server_tools(server) {
            if !tool_disabled(&config, tool.name()) {
                tool_builder = tool_builder.register_dyn(tool);
            }
        }
    }
    let tools = Arc::new(tool_builder.build());
    // Same backfill for skill_load's dispatch-steering cell (a requested
    // name that matches a registered tool answers "call it by name").
    if let Some(cell) = tools.skill_load_catalog_cell() {
        *cell.write().await = Some(Arc::clone(&tools));
    }
    let agents = match agent_override {
        Some(agents) => agents,
        None => Arc::new(
            AgentPool::from_config_with_catalog(
                Arc::clone(&config),
                Arc::clone(store),
                Arc::clone(&tools),
            )
            .await?,
        ),
    };
    let agent_events = Arc::clone(&events);
    agents
        .set_oxloop_event_sink(Some(Arc::new(move |run, event, seq| {
            let _ = agent_events.emit(shared::events::RuntimeEvent {
                sequence: 0,
                occurred_at: event.timestamp,
                session_id: Some(run.session_id.to_string()),
                run_id: Some(run.run_id.clone()),
                payload: shared::events::RuntimeEventPayload::OxLoop(shared::events::OxLoopEvent {
                    runtime: run.runtime.clone(),
                    status: serde_json::to_value(&run.status)
                        .ok()
                        .and_then(|value| value.as_str().map(str::to_owned))
                        .unwrap_or_else(|| "unknown".to_string()),
                    current_iteration: run.current_iteration,
                    telemetry: serde_json::to_value(&run.telemetry)
                        .unwrap_or(serde_json::Value::Null),
                    event: serde_json::to_value(event).unwrap_or(serde_json::Value::Null),
                    seq,
                }),
            });
        })))
        .await;
    // The same hub carries the live-activity rail. A benchmark cell has no
    // request-scoped sink (chat sends mint one per turn), so without a pool
    // binding every cell frame is dropped — its deltas, and the
    // "waiting for the provider's first byte" announcement that tells an
    // operator a slow cell is alive. A per-send sink still wins on top.
    let activity_events = Arc::clone(&events);
    agents
        .set_activity_sink(Some(Arc::new(move |event| {
            let _ = activity_events.emit(shared::events::RuntimeEvent {
                sequence: 0,
                occurred_at: event.timestamp,
                session_id: Some(event.session_id.to_string()),
                run_id: Some(event.run_id.to_string()),
                payload: shared::events::RuntimeEventPayload::AgentActivity(event),
            });
        })))
        .await;
    let router_provider = config
        .brain_router
        .router_model
        .as_deref()
        .or_else(|| {
            config
                .multi_agent
                .agents
                .iter()
                .find(|(_, profile)| {
                    // The default classifier must be a model still on offer: an
                    // archived profile is a retired upstream, so it cannot be
                    // the router's fallback brain.
                    !profile.archived && profile.role == llm_providers::AgentRole::Small
                })
                .map(|(name, _)| name.as_str())
        })
        .and_then(|name| agents.provider_for(name).ok());
    // The classifier engine's provider: built eagerly (the sidecar's hello
    // handshake declares capability before any route binds it). Any failure —
    // unbound slot, missing binary, unreachable endpoint — degrades to the
    // deterministic engine with a warning, exactly like the prompt engine
    // with no router provider: Auto mode stays functional.
    let decision_provider = if config.brain_router.enabled
        && config.brain_router.engine == config::BrainRouterEngine::Classifier
    {
        let bound = config
            .decision
            .slots
            .get("router")
            .and_then(|name| config.decision.providers.get(name));
        match bound {
            Some(provider_config) => {
                match llm_providers::build_decision_provider(
                    provider_config,
                    &config.agent.workspace,
                )
                .await
                {
                    Ok(provider) => Some(provider),
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            "router decision provider failed to build; the engine will \
                             degrade to deterministic"
                        );
                        None
                    }
                }
            }
            None => {
                tracing::warn!(
                    "brain_router engine is 'classifier' but [decision.slots] router is unbound \
                     (add a slot binding to a [decision.providers] entry); degrading to \
                     deterministic"
                );
                None
            }
        }
    } else {
        None
    };
    let router = if config.brain_router.enabled {
        Some(brain_router::build_router_engine(
            &config.brain_router,
            router_provider,
            decision_provider,
        )?)
    } else {
        None
    };
    // The live-router probe broker: the engine + the shared candidate
    // roster (`router::cohort_candidates` — the same roster the Auto launch
    // endpoint routes over), so the `router_probe` harness tool measures the
    // same production engine chat mode uses.
    let router_probe = router.as_ref().map(|engine| {
        let roster = crate::router::cohort_candidates(&config);
        Arc::new(brain_router::RouterProbe::new(Arc::clone(engine), roster))
            as Arc<dyn shared::brain_router::RouterProbeBroker>
    });
    let swarm = Arc::new(
        SwarmFactory::new(
            Arc::downgrade(&agents),
            Arc::new(config.swarm.clone()),
            small_brain_agents.clone(),
        )
        .with_configured_agents(
            config
                .multi_agent
                .agents
                .iter()
                // Archived profiles never join the subagent universe: a
                // stored roster naming one drops it at the cascade, the same
                // rule a deleted profile follows.
                .filter(|(_, profile)| !profile.archived)
                .map(|(name, _)| name.clone())
                .collect::<HashSet<_>>(),
        )
        .with_agent_types(Arc::new(config.grug_agents.clone()))
        .with_parent_max_turns(config.agent.loop_config.max_turns as u64)
        .with_event_hub(events, Arc::clone(store), Arc::clone(&supervisor), id),
    );
    let consult =
        if config.consult.enabled && !big_brains.is_empty() && !small_brain_agents.is_empty() {
            // The consult ladder cycles by the same `[agent.loop] failover_*`
            // knobs as the fleet and swarm planner ladders, so one setting
            // governs every ladder sharing the breaker. Its wall clock is the
            // question's own bound — `[consult] max_turn_seconds`, falling
            // back to the loop's — because a consult that outlives its
            // question is not a recovery.
            let loop_config = &config.agent.loop_config;
            let round_policy = shared::failover::RoundPolicy {
                max_rounds: loop_config.failover_max_rounds,
                backoff_base_seconds: loop_config.failover_backoff_base_seconds,
                backoff_cap_seconds: loop_config.failover_backoff_cap_seconds,
            }
            .effective();
            let round_budget = config
                .consult
                .max_turn_seconds
                .or(loop_config.max_turn_seconds)
                .map(std::time::Duration::from_secs)
                .unwrap_or(std::time::Duration::MAX);
            Some(Arc::new(
                consult::Broker::new(
                    Arc::downgrade(&agents),
                    Arc::new(config.consult.clone()),
                    preferred_big_brain.expect("consult requires a configured Big Brain"),
                    big_brains.into_iter().collect(),
                )
                .with_round_walk(round_policy, round_budget)
                .with_supervisor(supervisor, id),
            ) as Arc<dyn tools::ConsultBroker>)
        } else {
            None
        };
    // Benchmark-query broker: read-only pivot over the store. Unlike consult,
    // no AgentPool/supervisor — it pivots existing run data and returns. Armed
    // when [benchmark_query] enabled (default). The broker clones the Arc<Store>
    // so it outlives this build_generation frame.
    let benchmark = if config.benchmark_query.enabled {
        Some(Arc::new(bench_query::Broker::new(Arc::clone(store)))
            as Arc<dyn tools::BenchmarkQueryBroker>)
    } else {
        None
    };
    // Benchmark-control broker: create/run/observe/cancel. Unlike the
    // query broker it also needs the live AgentPool (resolve_targets + the
    // target roster) and config (per-agent role for list_targets). Armed when
    // [benchmark_control] enabled (default). Shares the Arc<Store> so it
    // outlives this frame; the pool + config are the generation's own (pinned
    // for the life of this generation — a reload builds a fresh broker).
    let benchmark_control = if config.benchmark_control.enabled {
        Some(Arc::new(crate::benchmark_control::Broker::new(
            Arc::clone(store),
            Arc::clone(&agents),
            Arc::clone(&config),
        )) as Arc<dyn tools::BenchmarkControlBroker>)
    } else {
        None
    };
    Ok(RuntimeGeneration {
        id,
        config,
        agents,
        router,
        router_probe,
        tools,
        consult,
        benchmark,
        benchmark_control,
        swarm,
        mcp_servers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::supervisor::{RunKind, RunStatus, RunTicket};

    /// Wire-size drift guard for the FULL default chat surface — including the
    /// families the agent-crate `default_core_surface_stays_under_wire_budget`
    /// cannot see (grug/consult live in crates that test cannot depend on).
    ///
    /// Measures the wire SHAPE, not the catalog: `build_tool_schemas` sends
    /// each tool's `short_line()` (≤ `SHORT_LINE_MAX`), with the full prose
    /// delivered as Tier A alongside the tool's first result. The domain gate
    /// holds every `DOMAIN_TOOLS` member off an unadmitted run.
    ///
    /// Measured 11,126 bytes over 23 tools when this guard landed (with
    /// `render_check` held out to on-demand admission). The ceiling sits just
    /// above the measurement: raising it is a deliberate act — shrink something
    /// else first, or move the capability behind domain admission.
    ///
    /// 11,400 → 11,600 carries `listen_audio` (284 bytes) on the core surface,
    /// paired with `view_image`: a run that renders a clip mid-turn must be able
    /// to hear it without the tool being keyword-gated out of the prompt.
    /// Measured 11,476 bytes over 24 tools, both budgets otherwise unchanged.
    ///
    /// 11,600 → 11,950 carries `process_control`'s `until` predicates (port /
    /// http / file / job world-state waits that return the moment a condition
    /// holds instead of sleeping out a window). The growth is the capability's
    /// own parameter list plus one short prose block — measured 11,836 bytes
    /// over 24 tools — and no other tool's description was trimmed to pay for
    /// it. Revisit if the surface needs the bytes back.
    #[tokio::test]
    async fn default_wire_surface_stays_under_its_total_budget() {
        const DEFAULT_WIRE_BUDGET_BYTES: usize = 11_950;
        let config = Arc::new(config::Config::default());
        let mut builder = tools::ToolCatalogBuilder::new().register_builtins(&config.tools);
        for tool in agent::context_tools::context_tools() {
            builder = builder.register_dyn(tool);
        }
        for tool in agent::checkpoint_tools::checkpoint_tools() {
            builder = builder.register_dyn(tool);
        }
        for tool in agent::project_memory_tools::project_memory_tools() {
            builder = builder.register_dyn(tool);
        }
        for tool in swarm::swarm_tools(false) {
            builder = builder.register_dyn(tool);
        }
        for tool in swarm::grug_agent_tools(vec![("refactorer".into(), "d".into())]) {
            builder = builder.register_dyn(tool);
        }
        for tool in consult::consult_tools(vec!["big1".into()]) {
            builder = builder.register_dyn(tool);
        }
        for tool in tools::router_probe_tools() {
            builder = builder.register_dyn(tool);
        }
        for tool in bench_query::benchmark_tools() {
            builder = builder.register_dyn(tool);
        }
        for tool in tools::benchmark_control::benchmark_control_tools() {
            builder = builder.register_dyn(tool);
        }
        for tool in agent::web_search_tools::web_search_tools(Arc::clone(&config)) {
            builder = builder.register_dyn(tool);
        }
        builder = register_repo_index_tools(builder, &config);
        for tool in agent::question_tools::question_tools(&config) {
            builder = builder.register_dyn(tool);
        }
        let tmp = tempfile::tempdir().expect("tempdir");
        let memory = memory::Memory::load_persistent(&tmp.path().join("wire-budget.db"))
            .await
            .expect("memory");
        let store = std::sync::Arc::new(memory::Store::from(memory));
        for tool in agent::recall_tools::recall_tools(std::sync::Arc::clone(&store)) {
            builder = builder.register_dyn(tool);
        }
        for tool in agent::goal_tools::goal_tools(std::sync::Arc::clone(&store)) {
            builder = builder.register_dyn(tool);
        }
        for tool in
            agent::canvas_tools::canvas_tools(std::sync::Arc::clone(&store), Arc::clone(&config))
        {
            builder = builder.register_dyn(tool);
        }
        let catalog = builder.build();
        // The default chat surface: everything registered EXCEPT the
        // domain-gated names a session has not admitted.
        let mut rows: Vec<(usize, String)> = catalog
            .schemas()
            .into_iter()
            .filter(|schema| {
                !shared::types::DOMAIN_TOOLS
                    .iter()
                    .any(|tool| tool.name == schema.name)
            })
            .map(|schema| {
                let bytes = serde_json::to_string(&serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": schema.name,
                        "description": schema.short_line(),
                        "parameters": schema.parameters,
                    }
                }))
                .expect("serialize")
                .len();
                (bytes, schema.name.clone())
            })
            .collect();
        rows.sort();
        let total: usize = rows.iter().map(|(bytes, _)| bytes).sum();
        assert!(
            total <= DEFAULT_WIRE_BUDGET_BYTES,
            "the default wire surface serializes to {total} bytes over {} tools \
             (budget {DEFAULT_WIRE_BUDGET_BYTES}) — trim a description, drop a \
             roster entry, or move the capability behind domain admission: {rows:?}",
            rows.len()
        );
        // The two tools the diet holds off by name stay off: a regression that
        // quietly re-admits one of them spends the budget the guard just
        // reclaimed, and this names the culprit directly.
        assert!(
            !rows.iter().any(|(_, name)| name == "render_check"),
            "render_check is domain-gated on demand; it must not ride the default wire"
        );
    }

    /// The bundled and user roots are runtime-resolved, never deserialized, so
    /// every caller that loads a config from disk must run the same rule — the
    /// CLI listing skills against two `None` roots once scanned the workspace
    /// alone and told the operator all three scopes had been checked.
    #[test]
    fn skill_roots_resolve_from_the_home_and_config_dirs() {
        let home = tempfile::tempdir().expect("tempdir");
        let config_dir = tempfile::tempdir().expect("tempdir");
        let config = config::Config::default();
        assert_eq!(
            config.agent.loop_config.skills_user_root, None,
            "a config loaded from disk carries neither runtime-only root"
        );

        let mut found = config.clone();
        resolve_skill_roots_in(
            &mut found,
            Some(home.path()),
            Some(config_dir.path().to_path_buf()),
        );
        assert_eq!(
            found.agent.loop_config.skills_user_root, None,
            "no ~/.agents/skills directory yet ⇒ no user scope"
        );
        assert_eq!(
            found.agent.loop_config.skills_bundled_root,
            Some(config_dir.path().join("skills-bundled"))
        );

        std::fs::create_dir_all(home.path().join(skills::USER_SKILLS_PATH)).expect("user root");
        let mut with_user = config.clone();
        resolve_skill_roots_in(
            &mut with_user,
            Some(home.path()),
            Some(config_dir.path().to_path_buf()),
        );
        assert_eq!(
            with_user.agent.loop_config.skills_user_root,
            Some(home.path().join(skills::USER_SKILLS_PATH))
        );

        // A pinned root is the caller's decision (benchmark isolation, a
        // deployment with its own scope) and resolution must not override it.
        let mut pinned = config.clone();
        let pinned_root = config_dir.path().join("pinned-skills");
        pinned.agent.loop_config.skills_user_root = Some(pinned_root.clone());
        resolve_skill_roots_in(&mut pinned, Some(home.path()), None);
        assert_eq!(pinned.agent.loop_config.skills_user_root, Some(pinned_root));
    }

    /// `[features] skills = off` is the master switch: no roots are resolved —
    /// a disabled deployment must not touch `~/.agents/skills` or materialize
    /// bundled packages — and `skill_load` is disabled with it.
    #[test]
    fn skills_feature_off_resolves_no_roots_and_disables_skill_load() {
        let mut config = config::Config::default();
        config.features.skills = false;

        resolve_skill_roots(&mut config);

        assert_eq!(config.agent.loop_config.skills_user_root, None);
        assert_eq!(config.agent.loop_config.skills_bundled_root, None);
        assert!(
            config
                .tools
                .disabled
                .iter()
                .any(|name| name == "skill_load"),
            "the master switch must disable skill_load: {:?}",
            config.tools.disabled
        );
    }

    /// The kill switch has three independent dials, and each must be provable
    /// on its own: the `[agent.loop] repo_index` flag removes the whole
    /// family, `tools.disabled` removes one name, and the per-session
    /// git-workspace conditioning (asserted in the agent crate) removes it from
    /// a non-repo session. This test pins the two generation-build dials.
    #[test]
    fn the_repo_index_family_honors_the_flag_and_the_disabled_list() {
        let base = config::Config::default();

        let family = |config: &config::Config| -> Vec<String> {
            register_repo_index_tools(tools::ToolCatalogBuilder::new(), &Arc::new(config.clone()))
                .build()
                .names()
                .into_iter()
                .filter(|name| tools::REPO_INDEX_TOOLS.contains(&name.as_str()))
                .collect()
        };

        // Default: all three registered (the catalog returns names sorted).
        assert_eq!(
            family(&base),
            vec![
                "repo_context".to_string(),
                "repo_map".to_string(),
                "repo_symbols".to_string()
            ]
        );

        // `[agent.loop] repo_index = false` — the operator's kill switch.
        let mut killed = base.clone();
        killed.agent.loop_config.repo_index = false;
        assert!(family(&killed).is_empty(), "flag-off still registered");

        // `tools.disabled` — per-name, family otherwise intact.
        let mut one_off = base.clone();
        one_off.tools.disabled = vec!["repo_context".to_string()];
        assert_eq!(
            family(&one_off),
            vec!["repo_map".to_string(), "repo_symbols".to_string()]
        );
    }

    /// R30: the terminal event's artifact summary drives the
    /// child row's artifact columns + integration state. A denied write (no
    /// summary) or a clean worktree (summary without a commit) must read
    /// `no_changes` — `pending_review` implied integrable work forever.
    #[test]
    fn artifact_row_fields_map_capture_and_absence_honestly() {
        let summary = shared::swarm::SwarmArtifactSummary {
            status: "captured".to_string(),
            changed_file_count: 2,
            insertions: 10,
            deletions: 1,
            child_index: Some(1),
            commit_sha: Some("abc123".to_string()),
            ref_name: Some("refs/oxagent/swarm/run-1/1".to_string()),
            pr_url: None,
        };
        let (r, c, state) = artifact_row_fields(Some(&summary));
        assert_eq!(r.as_deref(), Some("refs/oxagent/swarm/run-1/1"));
        assert_eq!(c.as_deref(), Some("abc123"));
        assert_eq!(state, "pending_review");

        // A clean worktree: the capture ran but produced no commit/ref.
        let clean = shared::swarm::SwarmArtifactSummary {
            status: "no_changes".to_string(),
            changed_file_count: 0,
            insertions: 0,
            deletions: 0,
            child_index: Some(1),
            commit_sha: None,
            ref_name: None,
            pr_url: None,
        };
        let (r, c, state) = artifact_row_fields(Some(&clean));
        assert!(r.is_none() && c.is_none());
        assert_eq!(state, "no_changes");

        // No summary at all: read-only child, denied write, or failed run.
        let (r, c, state) = artifact_row_fields(None);
        assert!(r.is_none() && c.is_none());
        assert_eq!(state, "no_changes");
    }

    #[tokio::test]
    async fn builder_pins_generation_and_reload_activates_next_generation() {
        let workspace = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.agent.workspace = workspace.path().to_path_buf();
        config.agent.memory_path = PathBuf::from("memory.db");

        let runtime = RuntimeBuilder::new(config.clone())
            .await
            .unwrap()
            .build()
            .await
            .unwrap();
        let first = runtime.generation();
        assert_eq!(first.id, 1);

        config.agent.loop_config.max_turns += 1;
        let receipt = runtime.reload(ConfigEdit::Replace(config)).await.unwrap();
        assert_eq!(receipt.previous_generation_id, 1);
        assert_eq!(receipt.generation_id, 2);
        assert_eq!(first.id, 1, "a run keeps its pinned generation alive");
        assert_eq!(runtime.generation().id, 2);
    }

    #[tokio::test]
    async fn reload_rebuilds_generation_owned_extensions_together() {
        let workspace = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.agent.workspace = workspace.path().to_path_buf();
        config.agent.memory_path = PathBuf::from("memory.db");
        let mut small = config.multi_agent.agents["local"].clone();
        small.role = llm_providers::AgentRole::Small;
        config.multi_agent.agents.insert("small".to_string(), small);
        // The router is one of the generation-owned extensions under test,
        // and Auto routing is opt-in by default — enable it explicitly.
        config.brain_router.enabled = true;
        // Consult is opt-in by default too — arm it so its broker is under test.
        config.consult.enabled = true;

        let runtime = RuntimeBuilder::new(config.clone())
            .await
            .unwrap()
            .build()
            .await
            .unwrap();
        let first = runtime.generation();
        assert!(first.router.is_some());
        assert!(first.consult.is_some());

        let mut next_config = config;
        next_config.agent.loop_config.max_turns += 1;
        runtime
            .reload(ConfigEdit::Replace(next_config))
            .await
            .unwrap();
        let next = runtime.generation();

        assert_ne!(Arc::as_ptr(&first.agents), Arc::as_ptr(&next.agents));
        assert_ne!(
            first.router.as_ref().map(Arc::as_ptr),
            next.router.as_ref().map(Arc::as_ptr)
        );
        assert_ne!(
            first.consult.as_ref().map(Arc::as_ptr),
            next.consult.as_ref().map(Arc::as_ptr)
        );
        assert_ne!(Arc::as_ptr(&first.swarm), Arc::as_ptr(&next.swarm));
    }

    /// The gateway-settings consumers (`config_snapshot`, refresh TTL reads,
    /// benchmark capacity) read `runtime.generation().config` — the
    /// generation-owned surface of the reload-reachability contract. Pin that
    /// it follows `ConfigEdit::Replace`: a gateway-settings PATCH must be
    /// visible on the next read, not after a restart.
    #[tokio::test]
    async fn reload_updates_the_config_snapshot_surface() {
        let workspace = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.agent.workspace = workspace.path().to_path_buf();
        config.agent.memory_path = PathBuf::from("memory.db");

        let runtime = RuntimeBuilder::new(config.clone())
            .await
            .unwrap()
            .build()
            .await
            .unwrap();

        assert_eq!(
            runtime
                .generation()
                .config
                .gateway
                .runtime
                .benchmark_max_concurrency,
            1
        );

        let mut next = config;
        next.gateway.runtime.benchmark_max_concurrency = 4;
        runtime.reload(ConfigEdit::Replace(next)).await.unwrap();

        assert_eq!(
            runtime
                .generation()
                .config
                .gateway
                .runtime
                .benchmark_max_concurrency,
            4
        );
    }

    #[tokio::test]
    async fn failed_reload_preserves_disk_config_and_live_generation() {
        let workspace = tempfile::tempdir().unwrap();
        let config_path = workspace.path().join("config.toml");
        let mut config = Config::default();
        config.agent.workspace = workspace.path().to_path_buf();
        config.agent.memory_path = PathBuf::from("memory.db");
        config.save_to_path(&config_path).unwrap();

        let runtime = RuntimeBuilder::new(config)
            .await
            .unwrap()
            .with_config_path(config_path.clone())
            .build()
            .await
            .unwrap();
        let before_bytes = std::fs::read(&config_path).unwrap();
        let mut invalid = (*runtime.generation().config).clone();
        invalid.agent.model.clear();

        assert!(runtime.reload(ConfigEdit::Replace(invalid)).await.is_err());
        assert_eq!(runtime.generation().id, 1);
        assert_eq!(std::fs::read(config_path).unwrap(), before_bytes);
    }

    #[tokio::test]
    async fn host_supervisor_enforces_one_interactive_run_per_session() {
        let supervisor = HostRunSupervisor::new();
        let ticket = |run_id: &str, kind: RunKind| RunTicket {
            run_id: run_id.to_string(),
            session_id: Some("session-1".to_string()),
            kind,
            parent_run_id: None,
            generation_id: 1,
            created_at: chrono::Utc::now(),
        };
        supervisor
            .register(ticket("chat-1", RunKind::Chat))
            .await
            .unwrap();
        assert!(supervisor
            .register(ticket("auto-1", RunKind::Auto))
            .await
            .is_err());
        supervisor
            .transition("chat-1", RunStatus::Running)
            .await
            .unwrap();
        assert_eq!(supervisor.active_runs().await.unwrap().len(), 1);
        supervisor
            .transition("chat-1", RunStatus::Completed)
            .await
            .unwrap();
        supervisor.remove("chat-1").await.unwrap();
        supervisor
            .register(ticket("auto-1", RunKind::Auto))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn gateway_start_registers_runtime_owned_worker_and_shutdowns() {
        let workspace = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.agent.workspace = workspace.path().to_path_buf();
        config.agent.memory_path = PathBuf::from("memory.db");

        let runtime = RuntimeBuilder::new(config)
            .await
            .unwrap()
            .build()
            .await
            .unwrap();
        let guard = runtime.start(RuntimeMode::Gateway).await.unwrap();
        assert_eq!(guard.worker_count, 2);
        runtime.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn shutdown_cancels_live_runs_and_finalizes_their_durable_rows() {
        // G8: the exit path must land every live run terminal before the
        // process goes down — the drain cancels, a well-behaved driver
        // observes and removes, and a durable row nothing finalized (the
        // run wedged past its grace) is terminalized by
        // `finalize_at_shutdown` instead of waiting for the next boot's
        // orphan sweep ("Run interrupted by shutdown" is the signature).
        let workspace = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.agent.workspace = workspace.path().to_path_buf();
        config.agent.memory_path = PathBuf::from("memory.db");
        let runtime = RuntimeBuilder::new(config)
            .await
            .unwrap()
            .build()
            .await
            .unwrap();
        let store = Arc::clone(runtime.store());

        // Two live runs on two sessions: one with a driver that observes
        // cancellation (the normal shape), one registered but wedged
        // (nothing will ever transition it — the drain times out and
        // finalization is its net). Separate sessions because the
        // single-active-run guard permits one top-level chat run each.
        let ticket = |run_id: &str, session_id: &str| RunTicket {
            run_id: run_id.to_string(),
            session_id: Some(session_id.to_string()),
            kind: RunKind::Chat,
            parent_run_id: None,
            generation_id: runtime.generation().id,
            created_at: chrono::Utc::now(),
        };
        runtime
            .runs()
            .register(ticket("g8-driven", "sess-g8-a"))
            .await
            .unwrap();
        runtime
            .runs()
            .transition("g8-driven", RunStatus::Running)
            .await
            .unwrap();
        runtime
            .runs()
            .register(ticket("g8-wedged", "sess-g8-b"))
            .await
            .unwrap();
        runtime
            .runs()
            .transition("g8-wedged", RunStatus::Running)
            .await
            .unwrap();

        store.ensure_session(&"sess-g8-a".to_string()).await;
        store.ensure_session(&"sess-g8-b".to_string()).await;
        let now = chrono::Utc::now();
        let row = |run_id: &str, session_id: &str| memory::AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: run_id.to_string(),
            session_id: session_id.to_string(),
            channel: "chat".to_string(),
            user_id: None,
            model: "test".to_string(),
            thread_id: session_id.to_string(),
            route_mode: None,
            requested_agent: None,
            selected_agent: None,
            status: "running".to_string(),
            started_at: now,
            finished_at: None,
            final_response: None,
            final_reasoning: None,
            error: None,
            total_tool_calls: 0,
            steps: Vec::new(),
            events: Vec::new(),
            command_approvals: Vec::new(),
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            reported_reasoning_tokens: 0,
            reasoning_tokens_complete: false,
            estimated_reasoning_tokens: 0,
            usage_source: "unknown".to_string(),
            provider_attempts: None,
            provider_retry_count: None,
            provider_attempts_complete: false,
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 0,

            prompt_section_sizes: Vec::new(),
            tool_surface_bytes: None,
        };
        store
            .record_agent_run(row("g8-driven", "sess-g8-a"))
            .await
            .unwrap();
        store
            .record_agent_run(row("g8-wedged", "sess-g8-b"))
            .await
            .unwrap();

        let driven = Arc::clone(runtime.runs());
        let driver = tokio::spawn(async move {
            let cancellation = driven
                .cancellation_token("g8-driven")
                .await
                .expect("registered run carries a cancellation token");
            cancellation.cancelled().await;
            driven
                .transition("g8-driven", RunStatus::Cancelled)
                .await
                .unwrap();
            driven.remove("g8-driven").await.unwrap();
        });

        let started = tokio::time::Instant::now();
        runtime.shutdown().await.unwrap();
        // The wedged run burns its drain grace (SHUTDOWN_RUN_DRAIN); the
        // whole exit still fits the rebudgeted window.
        assert!(
            started.elapsed() < std::time::Duration::from_secs(6),
            "shutdown should complete inside the drain budget, took {:?}",
            started.elapsed()
        );
        driver.await.unwrap();

        // Both durable rows read terminal — the driven one via its driver,
        // the wedged one via finalize_at_shutdown.
        let driven_row = store.get_agent_run("g8-driven").await.unwrap().unwrap();
        assert_eq!(driven_row.status, "interrupted");
        assert!(driven_row.finished_at.is_some());
        let wedged_row = store.get_agent_run("g8-wedged").await.unwrap().unwrap();
        assert_eq!(wedged_row.status, "interrupted");
        assert!(wedged_row.finished_at.is_some());
    }

    // Paused clock: this test asserts a RELATIONSHIP between durations —
    // the drain returns at the global budget, not at under + full-budget.
    // On the real clock that relationship is decided by whether the OS
    // descheduled the thread inside a 5ms window, which makes the bound a
    // test of the scheduler rather than of the drain. Paused, the two
    // sleeps and the budget are exact and the arithmetic is what is
    // asserted.
    #[tokio::test(start_paused = true)]
    async fn runtime_worker_drain_uses_one_global_deadline() {
        // One worker lands UNDER the budget, one held PAST it: the deadline
        // is global, so the under-budget worker's completion must not buy
        // the over-budget one a fresh wait. A per-worker budget would
        // stretch the drain to ~under + full-budget (~30ms here); the
        // global shape returns at ~the budget itself (~20ms).
        let workers = RuntimeWorkers::new();
        workers.tasks.lock().await.extend([
            tokio::spawn(async {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }),
            tokio::spawn(async {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }),
        ]);
        let started = tokio::time::Instant::now();
        workers.drain(std::time::Duration::from_millis(20)).await;
        let elapsed = started.elapsed();
        assert!(
            elapsed >= std::time::Duration::from_millis(10),
            "the under-budget worker is awaited to completion ({elapsed:?})"
        );
        assert!(
            elapsed < std::time::Duration::from_millis(25),
            "one global deadline: the drain returns at ~the budget, not a fresh per-worker wait ({elapsed:?})"
        );
    }

    #[tokio::test]
    async fn feature_flags_off_remove_tools_brokers_and_swarm_binding() {
        let workspace = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.agent.workspace = workspace.path().to_path_buf();
        config.agent.memory_path = PathBuf::from("memory.db");
        // A Small brain would arm swarm children by default; consult and the
        // router are opt-in. Explicit flags keep every extension off here.
        let mut small = config.multi_agent.agents["local"].clone();
        small.role = llm_providers::AgentRole::Small;
        config.multi_agent.agents.insert("small".to_string(), small);
        config.swarm.enabled = false;
        config.consult.enabled = false;
        config.brain_router.enabled = false;
        config.benchmark_query.enabled = false;
        config.agent.loop_config.recall_tool = false;
        config.agent.loop_config.summarize_tool = false;
        config.agent.loop_config.checkpoint_tools = false;
        config.agent.loop_config.project_memory = false;

        let runtime = RuntimeBuilder::new(config)
            .await
            .unwrap()
            .build()
            .await
            .unwrap();
        let generation = runtime.generation();
        assert!(generation.router.is_none());
        assert!(generation.consult.is_none());
        assert!(generation.benchmark.is_none());
        for tool in [
            "swarm_spawn",
            "swarm_apply",
            "grug_agent",
            "consult",
            "benchmark_query",
            "recall_sessions",
            "summarize_paths",
            "workspace_snapshot",
            "workspace_restore",
            "project_memory",
        ] {
            assert!(
                !generation.tools.has(tool),
                "tool `{tool}` must be absent when its feature flag is off"
            );
        }
        // The run-scoped orchestrator binding honors the switch too, so every
        // swarm dispatch path sees the same unavailable state.
        let context = shared::swarm::SwarmRunContext {
            child_sandbox_mode: None,
            apply_policy: "agent".to_string(),
            swarm_run_id: "swarm-test".to_string(),
            worker_count: 1,
            approval_policy: "workspace".to_string(),
            worker_reasoning: std::collections::HashMap::new(),
            direct_writes: false,
            full_access_children: false,
            parent_network: shared::command_policy::NetworkPolicy::default(),
            parent_max_turns: None,
            worker_profiles: vec!["small".to_string()],
            parent_session_id: "s1".to_string(),
            started_at: chrono::Utc::now(),
            child_channel: true,
            cancel_token: None,
        };
        assert!(generation.swarm.for_run(context).is_none());
    }

    #[tokio::test]
    async fn swarm_factory_wave_note_reports_no_landings_without_a_live_wave() {
        // The steering × swarm join's factory surface: with no wave in flight
        // the post returns no landings — the caller's steer still lands as the
        // next parent turn through the inbox waiter, unchanged. The pool is
        // only upgraded at swarm_spawn, which this test never reaches, so a
        // dangling weak reference is enough.
        let factory = SwarmFactory::new(
            std::sync::Weak::new(),
            Arc::new(config::SwarmConfig::default()),
            HashSet::new(),
        );
        assert!(
            factory
                .post_operator_wave_note("no-wave-session", "steer!")
                .await
                .is_empty(),
            "no live wave boards on a fresh factory"
        );
    }

    #[tokio::test]
    async fn feature_flags_defaults_arm_swarm_and_benchmarks_but_not_opt_in_consult_or_router() {
        let workspace = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.agent.workspace = workspace.path().to_path_buf();
        config.agent.memory_path = PathBuf::from("memory.db");
        let mut small = config.multi_agent.agents["local"].clone();
        small.role = llm_providers::AgentRole::Small;
        config.multi_agent.agents.insert("small".to_string(), small);

        let runtime = RuntimeBuilder::new(config)
            .await
            .unwrap()
            .build()
            .await
            .unwrap();
        let generation = runtime.generation();
        // Auto routing and Consult are opt-in: default flags must NOT wire
        // either, so a send the operator aimed at a pin is never re-routed
        // (#1209) and no Small Brain reaches up until explicitly armed.
        assert!(generation.router.is_none());
        assert!(generation.consult.is_none());
        assert!(generation.benchmark.is_some());
        for tool in [
            "swarm_spawn",
            "swarm_apply",
            "grug_agent",
            "benchmark_query",
            "recall_sessions",
            "summarize_paths",
            "workspace_snapshot",
            "workspace_restore",
            "project_memory",
        ] {
            assert!(
                generation.tools.has(tool),
                "tool `{tool}` must be present under default feature flags"
            );
        }
        assert!(
            !generation.tools.has("consult"),
            "consult is opt-in and must not be registered under default flags"
        );
    }

    #[tokio::test]
    async fn archived_profiles_drop_out_of_every_delegation_roster() {
        // An archived profile is a retired upstream: it cannot join the
        // chat roster (stored picks naming it drop like deletions), and the
        // cascade never falls back onto it — a config whose ONLY smalls are
        // archived self-delegates on the live profile instead.
        let workspace = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.agent.workspace = workspace.path().to_path_buf();
        config.agent.memory_path = PathBuf::from("memory.db");
        let mut archived_small = config.multi_agent.agents["local"].clone();
        archived_small.role = llm_providers::AgentRole::Small;
        archived_small.archived = true;
        config
            .multi_agent
            .agents
            .insert("dead-small".to_string(), archived_small);
        let mut live_small = config.multi_agent.agents["local"].clone();
        live_small.role = llm_providers::AgentRole::Small;
        config
            .multi_agent
            .agents
            .insert("zsmall".to_string(), live_small);

        let runtime = RuntimeBuilder::new(config.clone())
            .await
            .unwrap()
            .build()
            .await
            .unwrap();
        let generation = runtime.generation();
        assert!(generation.tools.has("grug_agent"));

        let session_id = memory::SessionId::from("archived-roster".to_string());
        runtime
            .store()
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        // The stored pick names the archived profile: dropped like a
        // deletion, leaving the live small.
        runtime
            .store()
            .update_session_metadata(&session_id, |meta| {
                shared::types::apply_grug_roster(
                    meta,
                    Some(shared::types::GrugRoster {
                        workers: Some(vec!["dead-small".to_string()]),
                        ..Default::default()
                    }),
                );
            })
            .await
            .unwrap();
        let orchestrator = generation
            .swarm
            .for_chat_run(
                "archived-roster",
                "run-1",
                &config.security,
                tokio_util::sync::CancellationToken::new(),
            )
            .await
            .expect("a live profile exists → the binding exists");
        assert_eq!(
            orchestrator.run_context().worker_profiles,
            vec!["zsmall".to_string()],
            "the archived pick drops; the cascade never lands on it"
        );
        runtime.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn grug_agent_binds_and_self_delegates_without_a_small_brain() {
        // The roster cascade's tail: a config with profiles but NO Small
        // Brain still registers `grug_agent` and binds the chat orchestrator
        // — the effective roster falls back to every configured profile, so
        // a single-model setup delegates to itself in a fresh context. The
        // absence case is `[swarm] enabled = false` (feature_flags_off…).
        let workspace = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.agent.workspace = workspace.path().to_path_buf();
        config.agent.memory_path = PathBuf::from("memory.db");
        let runtime = RuntimeBuilder::new(config.clone())
            .await
            .unwrap()
            .build()
            .await
            .unwrap();
        let generation = runtime.generation();
        assert!(
            generation.tools.has("swarm_spawn"),
            "the wave tools register on [swarm] enabled alone (session gates hold them out)"
        );
        assert!(
            generation.tools.has("grug_agent"),
            "any configured profile → the grug_agent schema (the roster cascade always yields one)"
        );
        let orchestrator = generation
            .swarm
            .for_chat_run(
                "s1",
                "run-1",
                &config.security,
                tokio_util::sync::CancellationToken::new(),
            )
            .await
            .expect("the binding exists without a Small Brain");
        assert_eq!(
            orchestrator.run_context().worker_profiles,
            vec!["local".to_string()],
            "no Small Brain and no session roster → every configured profile"
        );
        runtime.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn for_chat_run_does_not_inherit_the_parent_turns_cancellation() {
        // Child lifetime belongs to the WAVE: a superseded turn, a dropped
        // stream, or a turn the operator stops cancels the RUN's token — never
        // the children's. Live evidence this guards: a parent run boundary at
        // 01:33:21 cancelled three children mid-model-call and their work died
        // with them.
        let workspace = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.agent.workspace = workspace.path().to_path_buf();
        config.agent.memory_path = PathBuf::from("memory.db");
        let runtime = RuntimeBuilder::new(config.clone())
            .await
            .unwrap()
            .build()
            .await
            .unwrap();
        let generation = runtime.generation();

        // A turn that is ALREADY dead when the binding is built: exactly the
        // state a superseded or stopped turn leaves behind.
        let parent_turn = tokio_util::sync::CancellationToken::new();
        parent_turn.cancel();
        let orchestrator = generation
            .swarm
            .for_chat_run("chat-parent", "run-1", &config.security, parent_turn)
            .await
            .expect("the binding exists with a configured profile");
        let wave = orchestrator
            .run_context()
            .cancel_token
            .expect("the wave carries its own token");
        assert!(
            !wave.is_cancelled(),
            "a dead parent turn must not cancel the wave's children"
        );
        runtime.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn for_chat_run_scopes_the_context_and_resolves_the_session_policy() {
        // With a Big + Small fleet the chat binding scopes to the run:
        // parent_session_id = the session, swarm_run_id = the run id, the
        // roster is the sorted Small Brain set, and the children's approval
        // policy is the session override (falling back to the config
        // default when unset). The full-access arm demands BOTH the roster
        // flag and the parent session's Full Access posture — the arm alone
        // stays inert.
        let workspace = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.agent.workspace = workspace.path().to_path_buf();
        config.agent.memory_path = PathBuf::from("memory.db");
        config.security.network_policy.enabled = true;
        config.security.approval_policy = config::ApprovalPolicy::Unattended;
        let mut small = config.multi_agent.agents["local"].clone();
        small.role = llm_providers::AgentRole::Small;
        config
            .multi_agent
            .agents
            .insert("zsmall".to_string(), small);
        let mut second = config.multi_agent.agents["local"].clone();
        second.role = llm_providers::AgentRole::Small;
        config
            .multi_agent
            .agents
            .insert("asmall".to_string(), second);

        let runtime = RuntimeBuilder::new(config.clone())
            .await
            .unwrap()
            .build()
            .await
            .unwrap();
        let generation = runtime.generation();
        assert!(generation.tools.has("grug_agent"));

        // With the override stamped: the children inherit it.
        let session_id = memory::SessionId::from("chat-parent".to_string());
        runtime
            .store()
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        runtime
            .store()
            .update_session_metadata(&session_id, |meta| {
                shared::types::apply_approval_policy(meta, Some("prompt"));
            })
            .await
            .unwrap();
        let orchestrator = generation
            .swarm
            .for_chat_run(
                "chat-parent",
                "run-9",
                &config.security,
                tokio_util::sync::CancellationToken::new(),
            )
            .await
            .expect("a Small Brain exists → the binding exists");
        let ctx = orchestrator.run_context();
        assert_eq!(ctx.parent_session_id, "chat-parent");
        assert_eq!(ctx.swarm_run_id, "run-9");
        assert_eq!(ctx.approval_policy, "prompt", "session override wins");
        assert_eq!(
            ctx.worker_profiles,
            vec!["asmall".to_string(), "zsmall".to_string()],
            "the roster is the sorted Small Brain set"
        );
        assert!(ctx.worker_count >= 1);
        assert_eq!(ctx.apply_policy, "agent");
        assert!(!ctx.direct_writes && !ctx.full_access_children);
        assert!(ctx.cancel_token.is_some(), "cancellation links the run");

        // A roster naming a BIG-marked profile is admitted verbatim: an
        // explicit session pick outranks the role taxonomy.
        runtime
            .store()
            .update_session_metadata(&session_id, |meta| {
                shared::types::apply_grug_roster(
                    meta,
                    Some(shared::types::GrugRoster {
                        workers: Some(vec!["local".to_string()]),
                        ..Default::default()
                    }),
                );
            })
            .await
            .unwrap();
        let orchestrator = generation
            .swarm
            .for_chat_run(
                "chat-parent",
                "run-10",
                &config.security,
                tokio_util::sync::CancellationToken::new(),
            )
            .await
            .expect("binding still armed");
        assert_eq!(
            orchestrator.run_context().worker_profiles,
            vec!["local".to_string()],
            "the session roster names any configured profile"
        );

        // The session roster's worker_count sizes the delegated wave — the
        // worker-slot dial persists here so the knob matches a chat-path wave.
        runtime
            .store()
            .update_session_metadata(&session_id, |meta| {
                shared::types::apply_grug_roster(
                    meta,
                    Some(shared::types::GrugRoster {
                        worker_count: Some(6),
                        ..Default::default()
                    }),
                );
            })
            .await
            .unwrap();
        let orchestrator = generation
            .swarm
            .for_chat_run(
                "chat-parent",
                "run-10b",
                &config.security,
                tokio_util::sync::CancellationToken::new(),
            )
            .await
            .expect("binding still armed");
        assert_eq!(
            orchestrator.run_context().worker_count,
            6,
            "the session roster's worker_count sizes the delegated wave"
        );

        // The full-access arm: the roster flag alone stays inert under a
        // prompt-approval session; unattended + full-access resolves it.
        let arm_roster = shared::types::GrugRoster {
            full_access_children: Some(true),
            direct_writes: Some(true),
            ..Default::default()
        };
        runtime
            .store()
            .update_session_metadata(&session_id, |meta| {
                shared::types::apply_grug_roster(meta, Some(arm_roster));
            })
            .await
            .unwrap();
        let orchestrator = generation
            .swarm
            .for_chat_run(
                "chat-parent",
                "run-11",
                &config.security,
                tokio_util::sync::CancellationToken::new(),
            )
            .await
            .expect("binding still armed");
        let ctx = orchestrator.run_context();
        assert!(
            ctx.direct_writes,
            "the direct-writes arm is the flag verbatim"
        );
        assert!(
            !ctx.full_access_children,
            "prompt approval → the full-access arm stays inert"
        );

        runtime
            .store()
            .update_session_metadata(&session_id, |meta| {
                shared::types::apply_approval_policy(meta, Some("unattended"));
                shared::types::apply_sandbox_mode(meta, Some("full-access"));
            })
            .await
            .unwrap();
        let orchestrator = generation
            .swarm
            .for_chat_run(
                "chat-parent",
                "run-12",
                &config.security,
                tokio_util::sync::CancellationToken::new(),
            )
            .await
            .expect("binding still armed");
        let ctx = orchestrator.run_context();
        assert_eq!(ctx.approval_policy, "unattended");
        assert!(
            ctx.full_access_children,
            "roster arm + unattended + full-access → the arm resolves"
        );

        // The parent's own posture is the grant: clear every roster flag and
        // the same Full Access session still hands its tier to its children.
        runtime
            .store()
            .update_session_metadata(&session_id, |meta| {
                shared::types::apply_grug_roster(meta, Some(shared::types::GrugRoster::default()));
            })
            .await
            .unwrap();
        let orchestrator = generation
            .swarm
            .for_chat_run(
                "chat-parent",
                "run-13",
                &config.security,
                tokio_util::sync::CancellationToken::new(),
            )
            .await
            .expect("binding still armed");
        assert!(
            orchestrator.run_context().full_access_children,
            "Full Access alone arms the children — no roster flag required"
        );

        // ...and an explicit `false` is the operator's veto.
        runtime
            .store()
            .update_session_metadata(&session_id, |meta| {
                shared::types::apply_grug_roster(
                    meta,
                    Some(shared::types::GrugRoster {
                        full_access_children: Some(false),
                        ..Default::default()
                    }),
                );
            })
            .await
            .unwrap();
        let orchestrator = generation
            .swarm
            .for_chat_run(
                "chat-parent",
                "run-14",
                &config.security,
                tokio_util::sync::CancellationToken::new(),
            )
            .await
            .expect("binding still armed");
        assert!(
            !orchestrator.run_context().full_access_children,
            "roster full_access_children = false vetoes the hand-down"
        );

        // Without the override: the caller's config default applies.
        runtime
            .store()
            .update_session_metadata(&session_id, |meta| {
                shared::types::apply_approval_policy(meta, None);
                shared::types::apply_sandbox_mode(meta, None);
            })
            .await
            .unwrap();
        let orchestrator = generation
            .swarm
            .for_chat_run(
                "chat-parent",
                "run-13",
                &config.security,
                tokio_util::sync::CancellationToken::new(),
            )
            .await
            .expect("binding still armed");
        assert_eq!(
            orchestrator.run_context().approval_policy,
            "unattended",
            "no session override → the config default"
        );
        assert!(
            !orchestrator.run_context().full_access_children,
            "the config default sandbox is not full-access → the arm is off"
        );
        runtime.shutdown().await.unwrap();
    }

    fn generation_config(default_agent: Option<&str>, consult_profile: Option<&str>) -> Config {
        let mut config = Config::default();
        for (name, role) in [
            ("beta_big", llm_providers::AgentRole::Big),
            ("alpha_big", llm_providers::AgentRole::Big),
            ("gamma_small", llm_providers::AgentRole::Small),
        ] {
            let mut agent: llm_providers::AgentConfig = serde_json::from_str(&format!(
                r#"{{"name":"{name}","provider":{{"model":"m"}}}}"#
            ))
            .unwrap();
            agent.role = role;
            config.multi_agent.agents.insert(name.to_string(), agent);
        }
        config.multi_agent.default_agent = default_agent.map(ToOwned::to_owned);
        config.consult.big_brain_profile = consult_profile.map(ToOwned::to_owned);
        config
    }

    fn sorted_big_brains(config: &Config) -> Vec<String> {
        let mut bigs: Vec<String> = config
            .multi_agent
            .agents
            .iter()
            .filter(|(_, profile)| profile.role == llm_providers::AgentRole::Big)
            .map(|(name, _)| name.clone())
            .collect();
        bigs.sort();
        bigs
    }

    #[test]
    fn consult_profile_wins_while_it_names_a_configured_big_brain() {
        let config = generation_config(Some("alpha_big"), Some("beta_big"));
        assert_eq!(
            resolve_preferred_big_brain(&config, &sorted_big_brains(&config)).as_deref(),
            Some("beta_big")
        );
    }

    #[test]
    fn dangling_consult_profile_falls_back_to_a_big_default_agent() {
        // The named profile is gone or was demoted to Small on the provider
        // surface: the reload must stay green and consult must resolve.
        let config = generation_config(Some("alpha_big"), Some("glm_5_3_flash"));
        assert_eq!(
            resolve_preferred_big_brain(&config, &sorted_big_brains(&config)).as_deref(),
            Some("alpha_big")
        );
    }

    #[test]
    fn dangling_consult_profile_with_a_small_default_falls_back_to_the_first_big() {
        let config = generation_config(Some("gamma_small"), Some("glm_5_3_flash"));
        assert_eq!(
            resolve_preferred_big_brain(&config, &sorted_big_brains(&config)).as_deref(),
            Some("alpha_big")
        );
    }

    #[test]
    fn unset_consult_profile_resolves_the_default_chain() {
        let config = generation_config(Some("gamma_small"), None);
        assert_eq!(
            resolve_preferred_big_brain(&config, &sorted_big_brains(&config)).as_deref(),
            Some("alpha_big")
        );
        let config = generation_config(Some("beta_big"), None);
        assert_eq!(
            resolve_preferred_big_brain(&config, &sorted_big_brains(&config)).as_deref(),
            Some("beta_big")
        );
    }

    fn run_record(run_id: &str, session_id: &str, status: &str) -> memory::AgentRunRecord {
        memory::AgentRunRecord {
            run_id: run_id.to_string(),
            session_id: session_id.to_string(),
            channel: "api".to_string(),
            user_id: None,
            model: "m".to_string(),
            thread_id: session_id.to_string(),
            route_mode: None,
            requested_agent: None,
            selected_agent: None,
            status: status.to_string(),
            started_at: chrono::Utc::now(),
            finished_at: Some(chrono::Utc::now()),
            final_response: None,
            final_reasoning: None,
            error: None,
            total_tool_calls: 0,
            harness_snapshot_id: None,
            steps: Vec::new(),
            events: Vec::new(),
            command_approvals: Vec::new(),
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            reported_reasoning_tokens: 0,
            reasoning_tokens_complete: false,
            estimated_reasoning_tokens: 0,
            usage_source: "unknown".to_string(),
            provider_attempts: None,
            provider_retry_count: None,
            provider_attempts_complete: false,
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 0,
            prompt_section_sizes: Vec::new(),
            tool_surface_bytes: None,
            thinking_style: None,
            reasoning_effort: None,
            final_message_id: None,
        }
    }

    async fn seed_delegated_wave(store: &memory::Store, run_id: &str) {
        store
            .create_session("parent".to_string(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        store
            .upsert_swarm_run(
                run_id,
                "parent",
                "wave goal",
                "running",
                2,
                "workspace",
                &chrono::Utc::now(),
                None,
                None,
                None,
            )
            .await
            .unwrap();
        store
            .set_swarm_run_origin(run_id, "delegated")
            .await
            .unwrap();
        store
            .upsert_swarm_child(
                run_id,
                "child-1",
                1,
                1,
                "w1",
                "task",
                "completed",
                None,
                None,
                "no_changes",
                None,
            )
            .await
            .unwrap();
        store
            .upsert_swarm_child(
                run_id,
                "child-2",
                1,
                2,
                "w2",
                "task",
                "started",
                None,
                None,
                "pending_review",
                None,
            )
            .await
            .unwrap();
    }

    /// A child outlives the chat turn that delegated it, so the turn's own
    /// finalize found it still working and left the delegated row `running`.
    /// The last child's terminal write closes it with the delegating run's
    /// outcome — the row otherwise reads RUNNING forever.
    #[tokio::test]
    async fn delegated_wave_row_settles_when_its_last_child_finishes_after_the_turn() {
        let (_runtime, store) = crate::test_support::test_runtime().await;
        let run_id = "wave-late-child";
        seed_delegated_wave(&store, run_id).await;
        store
            .record_agent_run(run_record(run_id, "parent", "llm_error"))
            .await
            .unwrap();

        // One child still working: the row must stay open.
        settle_delegated_wave_after_child(&store, run_id).await;
        let row = store.get_swarm_run(run_id).await.unwrap().unwrap();
        assert_eq!(row.status, "running");

        store
            .upsert_swarm_child(
                run_id,
                "child-2",
                1,
                2,
                "w2",
                "task",
                "completed",
                None,
                None,
                "no_changes",
                Some(4),
            )
            .await
            .unwrap();
        settle_delegated_wave_after_child(&store, run_id).await;

        let row = store.get_swarm_run(run_id).await.unwrap().unwrap();
        assert_eq!(
            row.status, "failed",
            "the delegating run's outcome owns the wave row"
        );
        assert!(row.finished_at.is_some());
    }

    /// A delegating run that is still live may open another wave: an
    /// all-terminal wave never settles its row on its own.
    #[tokio::test]
    async fn delegated_wave_row_stays_open_while_the_delegating_run_is_live() {
        let (_runtime, store) = crate::test_support::test_runtime().await;
        let run_id = "wave-live-turn";
        seed_delegated_wave(&store, run_id).await;
        store
            .record_agent_run(run_record(run_id, "parent", "running"))
            .await
            .unwrap();
        store
            .upsert_swarm_child(
                run_id,
                "child-2",
                1,
                2,
                "w2",
                "task",
                "completed",
                None,
                None,
                "no_changes",
                None,
            )
            .await
            .unwrap();

        settle_delegated_wave_after_child(&store, run_id).await;

        let row = store.get_swarm_run(run_id).await.unwrap().unwrap();
        assert_eq!(row.status, "running");
        assert!(row.finished_at.is_none());
    }
}
