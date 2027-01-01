//! Shared orchestration layer for OxAgent.
//!
//! Both the gateway (Axum handlers, for the UI) and the CLI call the functions
//! in this crate so each operation exists exactly once. The layer sits *below*
//! transport: it takes `Memory`, `Config`, `AgentPool` and returns domain
//! values. No HTTP, no WebSocket, no transport-state ownership.
//!
//! ## Boundary
//!
//! Anything that depends on gateway-only live state — the in-process
//! `BenchmarkScheduler` semaphore, the WebSocket `event_tx`, the background
//! `worker_notify`, or `AgentPool::process_message*` (live agent execution) —
//! stays in the gateway. The service functions here own only the pure
//! DB/config/runtime orchestration both surfaces share.

pub mod benchmark_catalog;
pub mod canvas;
pub mod checkpoints;
pub mod commit_message;
pub mod consults;
#[cfg(test)]
mod context_baseline;
mod facade;
pub mod git_bootstrap;
pub mod goal;
mod goal_drain;
pub mod mcp_bridge;
pub mod pier_benchmark;
pub mod project_init;
pub mod project_memory;
pub mod provider_setup;
mod recovery;
pub mod retention;
pub mod router;
pub mod run_usage;
pub mod runtime_guard;
mod schedule;
mod services;
pub mod session_stats;
mod slash;
pub mod spool;
mod supervisor;
pub mod swarm_presets;
pub mod usage_stats;
pub mod voice_polish;
mod work;

/// Fixtures shared by this crate's test modules.
#[cfg(test)]
pub(crate) mod test_support {
    use crate::OxAgentRuntime;
    use std::sync::Arc;

    /// A runtime bound to a throwaway workspace and a throwaway SQLite store.
    /// Three modules spelled this out byte-identically; one copy means a change
    /// to how a test runtime is wired lands once.
    pub(crate) async fn test_runtime() -> (OxAgentRuntime, Arc<memory::Store>) {
        let workspace = tempfile::tempdir().unwrap();
        let mut config = config::Config::default();
        config.agent.workspace = workspace.path().to_path_buf();
        config.agent.memory_path = std::path::PathBuf::from("memory.db");
        let store = Arc::new(memory::Store::from(
            memory::Memory::load_persistent(workspace.path().join("memory.db"))
                .await
                .unwrap(),
        ));
        let runtime = crate::RuntimeBuilder::from_config_and_store(config, Arc::clone(&store))
            .build()
            .await
            .unwrap();
        (runtime, store)
    }
}

pub use analytics::BenchmarkResults;
pub use benchmark_catalog::{install_shipped_benchmarks, ShippedBenchmarkInstallReport};
pub use consults::{list_session_consults, SessionConsults, CONSULT_PROJECTION_LIMIT};
pub use facade::{
    resolve_skill_roots, BenchmarkCancellation, BenchmarkExecutionHandle, ConfigEdit,
    OxAgentRuntime, ReloadReceipt, RuntimeBuilder, RuntimeGeneration, RuntimeMode, SwarmFactory,
};
pub use mcp_bridge::{server_catalog, McpServerCatalogEntry};
pub use provider_config::{
    hydrate_providers, import_providers_from_config, read_provider_catalog, save_connection,
    save_profile,
};
pub use providers::ProviderRow;
pub use recovery::{
    recover_interrupted_router_runs, recover_interrupted_swarm_runs, recover_startup,
    StartupRecoveryReport,
};
pub use run_usage::{
    run_usage_detail, session_run_usage, RunUsageCall, RunUsageDetail, RunUsageEntry, RunUsageLine,
};
pub use schedule::{next_scheduled_time, validate_schedule_expression};
pub use services::{
    AnalyticsService, ApprovalService, BenchmarkService, CanvasService, DeviceService,
    PromptDraftService, PromptService, ProviderService, PushSubscriptionService, ReceiptService,
    RecoveryService, RunService, RuntimeServices, SessionService, SwarmRunRollup, SwarmTokenRollup,
};
pub use session_stats::{session_stats, ModelStats, SessionStats};
pub use sessions::SessionFieldUpdate;
pub use slash::{
    compact_session, compaction_in_flight, dispatch_slash_command, receipt_text, CompactOutcome,
    SlashDispatch, SlashReceipt, SlashReply,
};
pub use supervisor::HostRunSupervisor;
pub use swarm_presets::{SwarmPresetRecord, SwarmPresetsService};
pub use work::WorkDriver;

mod analytics;
pub mod approvals;
mod benchmark_control;
mod benchmark_run;
mod provider_config;
mod providers;
mod receipts;
mod session_work;
mod sessions;

// Domain crates are re-exported through the runtime boundary so transport
// hosts do not declare or import application crates directly. The typed
// services remain the preferred API; these namespaces carry DTO/domain types
// needed by thin adapters without creating a second composition boundary.
pub use agent;
pub use benchmarks;
pub use brain_router;
pub use git;
pub use llm_providers;
pub use memory;
pub use skills;
pub use swarm;
pub use tools;

// Re-export the session-agent metadata key so callers of
// `sessions::set_session_agent` can read it back without depending on the
// `agent` crate directly.
pub use agent::SESSION_AGENT_KEY;
// Pre-run workspace-context preview — `SessionService::
// workspace_context` returns it, so transport adapters read the type from
// here (the spine keeps gateway → runtime only).
pub use agent::WorkspaceContextPreview;

/// Open the authoritative SQLite store for commands that only need durable
/// application services and do not need to start an agent generation.
pub async fn open_store(
    config: &config::Config,
) -> shared::error::Result<std::sync::Arc<memory::Store>> {
    let path = config.resolved_memory_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    memory::Store::open_sqlite(path).await
}

#[cfg(test)]
mod swarm_tool_name_sync {
    /// The agent's per-session swarm gate went stale when
    /// `swarm_channel` joined the registration set — every chat session
    /// shipped the wave-board tool's schema on the wire, and the only call it
    /// could make was into the "no wave channel bound" error. "Keep in sync
    /// with `swarm::swarm_tools()`" was prose; this makes it mechanical: the
    /// build fails if the registration set and the gate list diverge again.
    ///
    /// Since Grug Agents (P0) the family splits two ways, and both are pinned
    /// here in one place: the **session gate** list (`swarm_spawn`,
    /// `swarm_apply`, `swarm_status`, `swarm_channel`) and the **core-class**
    /// list (`grug_agent` — registered but never session-gated) must exactly
    /// partition the full registration set. A new swarm tool registers into
    /// one of the two lists or fails the build; a tool in neither can't
    /// happen silently. The wave family's domain triggers are pinned too —
    /// they are the keyword half of the family's OR admission.
    #[test]
    fn swarm_tool_names_stay_in_sync_with_the_swarm_registration() {
        let mut registered: Vec<String> = swarm::swarm_tools(true)
            .iter()
            .chain(swarm::grug_agent_tools(Vec::new()).iter())
            .map(|tool| tool.name().to_string())
            .collect();
        registered.sort();
        registered.dedup();
        assert!(
            registered.contains(&"swarm_channel".to_string()),
            "sanity: the full registration set (child_channel on) includes swarm_channel"
        );
        assert!(
            registered.contains(&"grug_agent".to_string()),
            "sanity: the full registration set includes the core-class grug_agent"
        );
        let gated = agent::swarm_delegation_tool_names();
        let core = agent::grug_core_tool_names();
        // Gate list ⊆ registration.
        for name in gated {
            assert!(
                registered.iter().any(|tool| tool.as_str() == *name),
                "session gate lists '{name}' but the swarm registration set no longer includes it"
            );
        }
        // Core-class list ⊆ registration.
        for name in core {
            assert!(
                registered.iter().any(|tool| tool.as_str() == *name),
                "core-class list has '{name}' but the swarm registration set no longer includes it"
            );
            assert!(
                !gated.contains(name),
                "'{name}' is core-class — it must never appear in the session gate list"
            );
        }
        // Every registered tool is gated or core-class — no third category a
        // chat surface could ship ungoverned.
        for name in &registered {
            let gated = gated.contains(&name.as_str()) || core.contains(&name.as_str());
            assert!(
                gated,
                "swarm tool '{name}' is registered but in neither the session gate list \
                 nor the core-class list — chat surfaces would ship it ungoverned"
            );
        }
        // Mode-gated domain-table entries: they must stay in the table (the
        // scoped-config hold-out and `/benchmark-mode on`'s whole-table
        // admission walk it) while carrying NO triggers — a message can
        // never admit them. The wave pair's owner is the swarm gate (launch
        // stamp, pill On, scored harness allowlist); the benchmark trio's is
        // the operator surface (`/benchmark-mode on`, operator toggle); the
        // deferred core dupes (the raw patch surfaces + the checklist
        // second name and plan-mode entry) ride the same operator surfaces —
        // the default chat wire carries `edit`/`write`/`todo` instead of the
        // raw pair, and scoped allowlists (benchmarks, swarm children) reach
        // them with the domain gate off.
        let domain_triggers = |name: &str| {
            shared::types::DOMAIN_TOOLS
                .iter()
                .find(|tool| tool.name == name)
                .map(|tool| tool.triggers)
        };
        for name in [
            "swarm_spawn",
            "swarm_apply",
            "swarm_status",
            "swarm_steer",
            "benchmark_control",
            "benchmark_inspect",
            "benchmark_query",
            "workspace_patch",
            "apply_patch",
            "update_plan",
            "enter_plan_mode",
        ] {
            let triggers = domain_triggers(name).unwrap_or_else(|| {
                panic!(
                    "'{name}' must stay in the domain table — the scoped-config hold-out and \
                     `/benchmark-mode on` whole-table admission walk it"
                )
            });
            assert!(
                triggers.is_empty(),
                "'{name}' must carry no keyword triggers — its admission is mode-gated, not \
                 message-gated: {triggers:?}"
            );
        }
        // The single-subagent face is deliberately NOT domain-gated: it rides
        // under the same explicit enables as the wave pair via the swarm gate.
        assert!(
            domain_triggers("grug_agent").is_none(),
            "grug_agent must stay out of the domain table — its admission is the swarm gate's \
             explicit enables, not domain-tool admission"
        );
    }
}
