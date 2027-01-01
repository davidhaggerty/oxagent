//! Swarm REST transport handlers.
//!
//! The runtime owns the run supervisor, generation, orchestration, persistence,
//! and typed events. This module only validates HTTP input and maps those
//! runtime operations to the established wire shapes.

use std::convert::Infallible;
use std::sync::Arc;

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    Json,
};
use serde::{Deserialize, Serialize};
use shared::supervisor::RunSupervisor;
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;

use super::{
    error::{json_error, json_error_message, json_feature_disabled, json_not_found, json_value},
    TransportState,
};

/// Lifecycle status exposed by the Swarm API.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SwarmRunStatus {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
    Interrupted,
}

impl SwarmRunStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
        }
    }

    fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::Interrupted
        )
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct SwarmRunRequest {
    pub goal: String,
    pub agent: Option<String>,
    pub worker_count: Option<usize>,
    pub approval_policy: Option<String>,
    /// Explicit worker roster — the profile ids this swarm may delegate to.
    /// `None` (or an empty list) means the default pool: every Small-marked
    /// profile when any exist, else every live profile.
    pub workers: Option<Vec<String>>,
    /// Per-run child sandbox override. Only `"full-access"` is accepted, and
    /// only alongside `approval_policy = "unattended"` — the chat Full Access
    /// composition (skip approval stops AND host-exec), operator-initiated,
    /// never model-facing. `None`/absent keeps the configured sandbox mode.
    pub sandbox_mode: Option<String>,
    /// Host-owned apply policy: `"agent"` (default) lets the planner call
    /// `swarm_apply` per the prompt guidance; `"manual"` makes the tool
    /// itself refuse so safety is mechanism, not prose.
    pub apply_policy: Option<String>,
    /// Per-worker outbound thinking level (Crew payloads): Small-Brain
    /// profile id → effort string (`off|minimal|low|medium|high`). The launch
    /// stamps each child session's `oxagent.reasoning_effort` so the child's
    /// provider requests carry the level. Unknown ids or unknown levels are
    /// rejected at the API boundary with the reason named.
    #[serde(default)]
    pub worker_reasoning: Option<std::collections::HashMap<String, String>>,
}

#[derive(Debug, Serialize)]
struct SwarmRunResult {
    status: SwarmRunStatus,
    content: String,
    agent: Option<String>,
    tokens_used: Option<u64>,
    duration_ms: u64,
    error: Option<String>,
    /// Every Big-Brain planner this run attempted, in order — more than one
    /// entry means a pre-delegation death failed over to the next candidate.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    planners_tried: Vec<String>,
    /// Token rollup over the whole launch (planner + children). Populated at
    /// finalize; `None` only when the underlying rows can't be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    token_rollup: Option<runtime::SwarmTokenRollup>,
    /// Mechanics rollup over the whole launch (wave-board uptake, child
    /// outcomes, AIMD flow). Populated at finalize; `None` when no wave
    /// ever drained into the planner's durable ledger.
    #[serde(skip_serializing_if = "Option::is_none")]
    rollup: Option<runtime::SwarmRunRollup>,
}

fn session_not_found(session_id: &str) -> Response {
    json_not_found("Session", session_id)
}

/// The planner failover roster: the primary planner first (any profile can
/// lead), then every other configured Big Brain — the role hint for
/// planner-capable models — name-sorted for determinism, each held to the
/// same ≥2-iteration rule the primary must pass. Archived profiles are never
/// candidates: a retired model is not a stand-in for a live planner.
pub(super) fn planner_failover_candidates(config: &config::Config, primary: &str) -> Vec<String> {
    let mut failovers: Vec<String> = config
        .multi_agent
        .agents
        .iter()
        .filter(|(name, profile)| {
            name.as_str() != primary
                && !profile.archived
                && profile.role == runtime::llm_providers::AgentRole::Big
                && planner_turn_budget_ok(profile.behavior.max_iterations)
        })
        .map(|(name, _)| name.clone())
        .collect();
    failovers.sort();
    let mut candidates = vec![primary.to_string()];
    candidates.append(&mut failovers);
    candidates
}

/// Whether a profile's turn cap can host a planning turn: it has to plan, spawn
/// a wave, and integrate the results. `0` is the Providers screen's "no turn
/// limit" (`render/providers.js`), not a zero budget — reading it as too small
/// made every unbounded planner unlaunchable.
fn planner_turn_budget_ok(max_iterations: usize) -> bool {
    max_iterations == 0 || max_iterations >= 2
}

/// Upper bound on one planner probe (`health_check` carries its own ~5s
/// request timeout; this is the belt-and-braces outer bound so a wedged
/// client can never stall a launch).
const PLANNER_PROBE_TIMEOUT_SECS: u64 = 10;

/// Pre-flight planner liveness probe (the 3-up plan's Phase 3a —
/// docs/grug-swarm.md): a dead primary planner used to pay its
/// full provider-timeout bill before the failover ladder engaged (live:
/// 181s × three consecutive launches). Walk the breaker-ordered ladder and
/// probe each candidate with one cheap provider liveness call; the first
/// candidate that answers is moved to the front and runs the launch, and the
/// probed-dead names are returned so the caller can trip their breaker
/// entries. Short-circuits at the first live candidate — the healthy case
/// costs exactly one probe. Every candidate probed dead keeps the ladder
/// unchanged: the probe may be wrong (or the whole fleet down), and the real
/// planning turns are where the truth surfaces. Pure over the injected
/// `probe` closure so the ordering contract is unit-testable.
async fn probe_planner_candidates<F, Fut>(
    candidates: Vec<String>,
    mut probe: F,
) -> (Vec<String>, Vec<String>)
where
    // Owned name: an async closure capturing a `&str` borrow fights the
    // single-`Fut` signature.
    F: FnMut(String) -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let mut probed_dead: Vec<String> = Vec::new();
    for (index, name) in candidates.iter().enumerate() {
        if probe(name.clone()).await {
            if index == 0 {
                // The primary answered — the ladder stands.
                return (candidates, probed_dead);
            }
            let mut ordered = vec![name.clone()];
            ordered.extend(candidates.iter().take(index).cloned());
            ordered.extend(candidates.iter().skip(index + 1).cloned());
            return (ordered, probed_dead);
        }
        probed_dead.push(name.clone());
    }
    (candidates, probed_dead)
}

pub(super) async fn run_swarm_goal(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SwarmRunRequest>,
) -> Response {
    if !state.runtime.sessions().exists(&session_id).await {
        return session_not_found(&session_id);
    }

    let goal = req.goal.trim();
    if goal.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "Swarm goal must not be empty");
    }

    let config = match state.config_snapshot() {
        Ok(config) => config,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    // Resolve the planner. The session's selected agent (or an explicit
    // request override) is the planner — any configured profile can lead a
    // swarm; `role` is a preference hint (it seeds failover/Auto defaults),
    // not a seat gate. When the resolved agent is missing or stale, fall back
    // to the first non-archived Big Brain (the role hint), else the first
    // non-archived profile.
    let resolved = match state
        .selected_agent_for_session(&session_id, req.agent.as_deref())
        .await
    {
        Ok(resolved) => resolved,
        Err(error) => return json_error(StatusCode::BAD_REQUEST, error.to_string()),
    };
    let planner = resolved
        .as_deref()
        .filter(|name| config.multi_agent.agents.contains_key(*name))
        .map(str::to_string)
        .or_else(|| {
            // The automatic fallback skips archived profiles; an explicit pick
            // above does not — a thread already planning on a model the
            // operator later retired keeps its planner.
            config
                .multi_agent
                .agents
                .iter()
                .filter(|(_, profile)| {
                    !profile.archived && profile.role == runtime::llm_providers::AgentRole::Big
                })
                .min_by_key(|(name, _)| name.as_str())
                .map(|(name, _)| name.clone())
        })
        .or_else(|| {
            config
                .multi_agent
                .agents
                .iter()
                .filter(|(_, profile)| !profile.archived)
                .min_by_key(|(name, _)| name.as_str())
                .map(|(name, _)| name.clone())
        });
    let Some(planner) = planner else {
        return json_error(
            StatusCode::CONFLICT,
            "Configure a model profile before launching a swarm",
        );
    };

    let Some(planner_config) = config.multi_agent.agents.get(&planner) else {
        return json_error(
            StatusCode::CONFLICT,
            format!(
                "Selected planner '{}' is not in the saved provider config",
                planner
            ),
        );
    };
    if !planner_turn_budget_ok(planner_config.behavior.max_iterations) {
        return json_error(
            StatusCode::CONFLICT,
            format!(
                "Planner '{}' has only {} iteration; Grug Swarm needs at least 2 \
                 (or 0 for no turn limit)",
                planner, planner_config.behavior.max_iterations
            ),
        );
    }

    let mut available_workers = config
        .multi_agent
        .agents
        .iter()
        .filter(|(_, profile)| {
            // A retired worker model is not a worker: the pool is what a launch
            // may fan out to, so an archived profile never joins it.
            !profile.archived
        })
        .map(|(id, profile)| (id.clone(), profile.provider.model.clone()))
        .collect::<Vec<_>>();
    available_workers.sort_by(|left, right| left.0.cmp(&right.0));
    if available_workers.is_empty() {
        return json_error(
            StatusCode::CONFLICT,
            "No model profile is available to run workers. Configure at least one model profile.",
        );
    }
    // An explicit worker roster narrows the pool: every entry must name a
    // configured, non-archived profile — any role (role is a preference hint,
    // not a roster gate). When the launch omits `workers`, the session's Grug
    // Agents roster (`oxagent.grug_roster` — the Subagents panel's
    // server-side selection) is the default, so a launch honors the same
    // eligibility the chat-side `grug_agent` calls see. With neither, the
    // default is every Small-marked profile when any exist (the hint), else
    // every live profile (a single-model setup self-delegates).
    let session_roster = state.session_service().grug_roster(&session_id).await;
    let requested_workers = match req.workers.as_deref().map(|workers| {
        workers
            .iter()
            .map(|name| name.trim())
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .collect::<Vec<_>>()
    }) {
        Some(workers) if !workers.is_empty() => Some(workers),
        _ => session_roster
            .as_ref()
            .and_then(|roster| roster.workers.clone())
            .filter(|workers| !workers.is_empty()),
    };
    let worker_pool = if let Some(requested) = requested_workers {
        let valid: std::collections::BTreeSet<&str> = available_workers
            .iter()
            .map(|(id, _)| id.as_str())
            .collect();
        let mut rejected = requested
            .iter()
            .filter(|name| !valid.contains(name.as_str()))
            .collect::<Vec<_>>();
        if let Some(bad) = rejected.pop() {
            let archived_hit = config
                .multi_agent
                .agents
                .get(bad.as_str())
                .is_some_and(|profile| profile.archived);
            return json_error(
                StatusCode::BAD_REQUEST,
                if archived_hit {
                    format!("workers entry '{bad}' is archived — pick a live profile")
                } else {
                    format!(
                        "workers entry '{bad}' is not a configured model profile; available: {}",
                        valid.iter().copied().collect::<Vec<_>>().join(", ")
                    )
                },
            );
        }
        let narrowed = available_workers
            .iter()
            .filter(|(id, _)| requested.iter().any(|name| name == id))
            .cloned()
            .collect::<Vec<_>>();
        if narrowed.is_empty() {
            return json_error(
                StatusCode::BAD_REQUEST,
                "the session's saved roster names no available worker profile; clear it via \
                 PATCH /sessions/:id/grug-roster or pass workers explicitly",
            );
        }
        narrowed
    } else {
        let smalls =
            available_workers
                .iter()
                .filter(|(id, _)| {
                    config.multi_agent.agents.get(id).is_some_and(|profile| {
                        profile.role == runtime::llm_providers::AgentRole::Small
                    })
                })
                .cloned()
                .collect::<Vec<_>>();
        if smalls.is_empty() {
            available_workers
        } else {
            smalls
        }
    };

    // An explicit worker_count may be 1 — the single-child swarm (Big plans,
    // exactly one worker carries the whole task) measured fastest-and-green
    // on bounded feature work, so it is a first-class shape, not an error.
    // Only the implicit default floors at 2: an unset count means "fan out",
    // and one slot by accident would serialize every wave. The implicit
    // default prefers the session roster's saved worker_count (the UI's
    // worker-slot dial) over the global `[swarm] default_workers`, so a
    // launch from a session opens the same width its delegated waves do.
    let worker_count = match req.worker_count {
        Some(count) => count.clamp(1, config.swarm.max_workers as usize),
        None => session_roster
            .as_ref()
            .and_then(|roster| roster.worker_count)
            .map(|count| count as usize)
            .unwrap_or(config.swarm.default_workers as usize)
            .clamp(2, config.swarm.max_workers as usize),
    };
    let child_channel = config.swarm.child_channel;
    let approval_policy = req
        .approval_policy
        .as_deref()
        .unwrap_or(match config.swarm.default_approval_policy {
            config::ApprovalPolicy::Prompt => "prompt",
            config::ApprovalPolicy::Workspace => "workspace",
            config::ApprovalPolicy::Unattended => "unattended",
        })
        .to_string();
    if !matches!(
        approval_policy.as_str(),
        "prompt" | "workspace" | "unattended"
    ) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "approval_policy must be one of prompt|workspace|unattended",
        );
    }

    // P2a/P2b launch overrides: resolve + gate at the API boundary. Full-access
    // children require `unattended` — the same composed state the chat Full
    // Access pill represents — and the pair is rejected otherwise so a stray
    // sandbox flag can never silently escalate children.
    let child_sandbox_mode = match req.sandbox_mode.as_deref() {
        None | Some("") => None,
        Some("full-access") => {
            if approval_policy != "unattended" {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "sandbox_mode = full-access requires approval_policy = unattended \
                     (full-access children skip per-action approvals — both dials or none)",
                );
            }
            Some("full-access".to_string())
        }
        Some(other) => {
            return json_error(
                StatusCode::BAD_REQUEST,
                format!("sandbox_mode must be \"full-access\" or omitted, got '{other}'"),
            );
        }
    };
    let apply_policy = match req.apply_policy.as_deref() {
        None | Some("") | Some("agent") => "agent".to_string(),
        Some("manual") => "manual".to_string(),
        Some("pr") => "pr".to_string(),
        Some(other) => {
            return json_error(
                StatusCode::BAD_REQUEST,
                format!("apply_policy must be \"agent\", \"manual\", or \"pr\", got '{other}'"),
            );
        }
    };

    // Per-worker thinking (Crew payloads): validate ids against the resolved
    // roster and levels against the shared enum here, so a typo'd Crew
    // surfaces at the API boundary instead of silently running children at
    // their profile defaults. When the launch omits them, the session's Grug
    // Agents roster supplies its saved levels (the same defaulting rule
    // `workers` follows above); a stale key resolves to nothing rather than
    // failing the launch.
    let worker_reasoning = match req.worker_reasoning.as_ref().filter(|map| !map.is_empty()) {
        None => match session_roster {
            Some(roster) => roster
                .worker_reasoning
                .unwrap_or_default()
                .into_iter()
                .filter_map(|(id, level)| {
                    shared::ReasoningEffort::parse(&level)
                        .filter(|_| worker_pool.iter().any(|(roster_id, _)| roster_id == &id))
                        .map(|effort| (id, effort))
                })
                .collect::<std::collections::HashMap<_, _>>(),
            None => Default::default(),
        },
        Some(map) => {
            let mut parsed = std::collections::HashMap::new();
            for (id, level) in map {
                if !worker_pool.iter().any(|(roster_id, _)| roster_id == id) {
                    return json_error(
                        StatusCode::BAD_REQUEST,
                        format!("worker_reasoning names '{id}', which is not in the resolved worker roster"),
                    );
                }
                let Some(effort) = shared::ReasoningEffort::parse(level) else {
                    return json_error(
                        StatusCode::BAD_REQUEST,
                        format!(
                            "worker_reasoning['{id}'] must be one of off|minimal|low|medium|high, got '{level}'"
                        ),
                    );
                };
                parsed.insert(id.clone(), effort);
            }
            parsed
        }
    };

    // Swarm isolation branches child worktrees from the workspace's HEAD, so
    // a workspace that isn't a Git repository blocks the swarm. Bootstrap it
    // here instead of requiring the operator to run `sessions git-bootstrap`
    // by hand — idempotent (an existing repository is untouched) — and fail
    // loud with the actionable reason when it can't be prepared.
    if let Err(error) =
        runtime::git_bootstrap::ensure_workspace_repository(&state.runtime, &session_id).await
    {
        return json_error(
            StatusCode::CONFLICT,
            format!("Swarm isolation needs a Git workspace: {error}"),
        );
    }

    let run_id = uuid::Uuid::new_v4().to_string();
    let generation = state.runtime.generation();
    let created_at = chrono::Utc::now();
    let ticket = shared::supervisor::RunTicket {
        run_id: run_id.clone(),
        session_id: Some(session_id.clone()),
        kind: shared::supervisor::RunKind::Swarm,
        parent_run_id: None,
        generation_id: generation.id,
        created_at,
    };
    if let Err(error) = state.runtime.runs().register(ticket).await {
        return json_error(StatusCode::CONFLICT, error.to_string());
    }

    // Admit the swarm delegation tools into this session's run surface. The
    // per-session gate (`oxagent.swarm_tools`) holds them out of normal chats'
    // cached prefixes by default; the launch is the explicit opt-in, stamped
    // before the supervised run so the planner (and follow-up waves on the
    // same session) dispatch `swarm_spawn`/`swarm_apply`. Idempotent.
    if let Err(error) = state
        .session_service()
        .set_swarm_tools(&session_id, Some(true))
        .await
    {
        finish_swarm_supervisor(&state, &run_id, shared::supervisor::RunStatus::Failed).await;
        return json_error_message(error);
    }

    if let Err(error) = state
        .runtime
        .durable_runs()
        .upsert_swarm_run(
            &run_id,
            &session_id,
            goal,
            "queued",
            worker_count,
            &approval_policy,
            &created_at,
            None,
            None,
            None,
        )
        .await
    {
        finish_swarm_supervisor(&state, &run_id, shared::supervisor::RunStatus::Failed).await;
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string());
    }

    // Planner failover roster: the primary planner first, then every other
    // configured Big Brain (name-sorted for determinism, deduped, each held to
    // the same ≥2-iteration rule). A planner that dies before delegating
    // anything is retried on the next candidate with the transcript rewound,
    // so one dead provider cannot kill the whole run. The circuit breaker
    // demotes profiles that failed a recent launch to the back of the ladder —
    // without it, a dead primary costs its full timeout bill on every launch.
    let (planner_candidates, demoted_planners) =
        shared::failover::global().order(&planner_failover_candidates(&config, &planner));
    if !demoted_planners.is_empty() {
        tracing::warn!(
            demoted = ?demoted_planners,
            ttl_minutes = shared::failover::BREAKER_TTL.num_minutes(),
            "swarm: demoting recently-failed planner(s) to the back of the failover ladder"
        );
    }

    // Roster honesty (F7): a single-entry roster means every worker runs the
    // same model — say that plainly so the planner scopes task size to a small
    // model's capability, instead of listing a bench it cannot choose from.
    let roster = planner_roster(&worker_pool);
    let mut user_message = include_str!("../../../../prompts/swarm-task.md")
        .replace("{roster}", &roster)
        .replace("{worker_count}", &worker_count.to_string())
        .replace("{max_waves}", &config.swarm.max_waves.to_string())
        .replace("{goal}", goal);
    // Relaunch semantics (F-E2E-9): a goal re-launched on a session whose
    // prior swarm runs already moved the workspace invites two failure
    // shapes — the planner reads the failed-attempt transcript and answers
    // conversationally ("completed without delegating"), or it rebuilds the
    // delivered work solo and the roster never spawns. Name the prior runs in
    // the planner prompt so a relaunch reads them as completed history and
    // delegates only the remaining delta.
    if let Ok(prior_runs) = state
        .runtime
        .durable_runs()
        .swarm_runs_for_session(&session_id, 5)
        .await
    {
        // This launch's own row is already persisted (queued) when the
        // planner message is composed — counting it told the planner there
        // were more prior runs than exist. Same-goal rows are the launch
        // itself (a retry never reuses a run id).
        let prior_runs: Vec<_> = prior_runs
            .into_iter()
            .filter(|run| run.goal != goal)
            .collect();
        if !prior_runs.is_empty() {
            let statuses = prior_runs
                .iter()
                .map(|run| run.status.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            user_message.push_str(&format!(
                "\n\nNote: {} earlier swarm run(s) exist on this session (statuses: {statuses}). \
                 Treat any workspace changes they produced as already-delivered history — do NOT \
                 rebuild them and do not answer conversationally. Delegate the REMAINING delta \
                 toward the goal above; if that goal is already fully met, verify the workspace \
                 and state so plainly instead of delegating.",
                prior_runs.len(),
            ));
        }
    }
    if apply_policy == "manual" {
        // Host-owned apply policy (P2b): tell the planner the tool will
        // refuse, so it reports artifacts instead of probing the refusal.
        user_message.push_str(
            "\n\nThe operator pinned apply policy to MANUAL for this run: \
             swarm_apply is disabled at the tool level. Report each child's \
             artifact id and what it produced — the operator applies changes \
             by hand. Do not attempt to apply.",
        );
    }
    if apply_policy == "pr" {
        // F-SWARM-12: under PR fan-out the landing happens automatically at
        // child completion (branch + push + one gh PR each); the planner's
        // job is to report the pull_request lines, not to apply.
        user_message.push_str(
            "\n\nThe operator pinned apply policy to PR for this run: each \
             child's captured work is published automatically as its own \
             GitHub pull request (branch `oxagent-swarm/…`). Report each \
             child's `pull_request` URL — or the `[pr]` failure note when \
             publication failed — in your summary. swarm_apply refuses under \
             this policy; integration review happens at the pull requests.",
        );
    }

    let worker_profiles = worker_pool
        .iter()
        .map(|(id, _)| id.clone())
        .collect::<Vec<_>>();
    let planner_for_response = planner.clone();
    let worker_profiles_for_response = worker_profiles.clone();
    // Sticky planner: when the operator didn't dictate one, the resolved
    // planner is pinned to the session after a successful run so later
    // launches on this session stop drifting to the alphabetical-first Big
    // Brain (planner changes reset the provider prefix cache and silently
    // change behavior mid-project).
    let pin_planner = req.agent.is_none();
    let cancel_token = state
        .runtime
        .runs()
        .cancellation_token(&run_id)
        .await
        .unwrap_or_else(CancellationToken::new);

    let task_state = state.clone();
    let task_session_id = session_id.clone();
    let task_run_id = run_id.clone();
    tokio::spawn(async move {
        run_swarm_goal_supervised(
            task_state,
            task_session_id,
            task_run_id,
            planner_candidates,
            user_message,
            worker_count,
            approval_policy,
            worker_profiles,
            child_channel,
            child_sandbox_mode,
            apply_policy,
            worker_reasoning,
            pin_planner,
            cancel_token,
        )
        .await;
    });

    (
        StatusCode::ACCEPTED,
        Json(serde_json::json!({
            "swarm_run_id": run_id,
            "session_id": session_id,
            "status": "queued",
            // Echo the resolved planner + worker roster so the client can show
            // what actually launched.
            "planner": planner_for_response,
            "workers": worker_profiles_for_response,
        })),
    )
        .into_response()
}

#[allow(clippy::too_many_arguments)]
async fn run_swarm_goal_supervised(
    state: TransportState,
    session_id: String,
    run_id: String,
    planner_candidates: Vec<String>,
    user_message: String,
    worker_count: usize,
    approval_policy: String,
    worker_profiles: Vec<String>,
    child_channel: bool,
    child_sandbox_mode: Option<String>,
    apply_policy: String,
    worker_reasoning: std::collections::HashMap<String, shared::ReasoningEffort>,
    pin_planner: bool,
    cancel_token: CancellationToken,
) {
    let _ = state
        .runtime
        .runs()
        .transition(&run_id, shared::supervisor::RunStatus::Running)
        .await;
    let _ = state
        .runtime
        .durable_runs()
        .update_swarm_run_status(&run_id, "running", None, None, None)
        .await;

    let generation = state.runtime.generation();
    let context = shared::swarm::SwarmRunContext {
        swarm_run_id: run_id.clone(),
        worker_count,
        approval_policy: approval_policy.clone(),
        worker_profiles,
        parent_session_id: session_id.clone(),
        started_at: chrono::Utc::now(),
        child_channel,
        child_sandbox_mode: child_sandbox_mode.clone(),
        apply_policy: apply_policy.clone(),
        cancel_token: Some(cancel_token.clone()),
        worker_reasoning,
        direct_writes: false,
        full_access_children: false,
        // The launch's own posture: a swarm launched from a session that has
        // network lets its children inherit it; a confined session does not.
        // A missing snapshot leaves the operator's safe default (no network).
        parent_network: state
            .config_snapshot()
            .map(|config| config.security.network_policy)
            .unwrap_or_default(),
        parent_max_turns: None,
    };
    let bindings = runtime::agent::RunBindings {
        run_id: run_id.clone(),
        generation_id: generation.id,
        cancellation: cancel_token.clone(),
        pause: state.runtime.runs().pause_signal(&run_id).await,
        approval_broker: None,
        swarm: generation.swarm.for_run(context),
        consult: generation.consult.clone(),
        router_probe: generation.router_probe.clone(),
        benchmark: generation.benchmark.clone(),
        benchmark_control: generation.benchmark_control.clone(),
        wave_channel: None,
        approved_command_prefixes: state.runtime.approvals().session_grants(&session_id),
        // The operator's `--approval` governs the whole run — this planning
        // turn included, not just the children the orchestrator spawns. Before
        // this field existed the planner ran under the session/config default
        // and stalled at every patch/exec/question approval while its children
        // ran free.
        approval_policy_override: serde_json::from_value::<config::ApprovalPolicy>(
            serde_json::Value::String(approval_policy.clone()),
        )
        .ok(),
        sandbox_read_only: false,
    };
    let history_start = state.runtime.sessions().history(&session_id).await.len();
    let started_at = std::time::Instant::now();

    // Pre-flight planner probe (`[swarm] planner_probe`, default on): skip
    // candidates whose provider is dead BEFORE they can bill a full
    // provider-timeout planning turn. Read after the breaker ordering, so a
    // probe failure both reorders THIS launch and demotes the profile on the
    // NEXT one.
    let planner_candidates = if state
        .config_snapshot()
        .map(|config| config.swarm.planner_probe)
        .unwrap_or(false)
    {
        let agents = Arc::clone(&generation.agents);
        let (ordered, probed_dead) = probe_planner_candidates(planner_candidates, |name| {
            let agents = Arc::clone(&agents);
            async move {
                match agents.provider_for(&name) {
                    Ok(provider) => tokio::time::timeout(
                        std::time::Duration::from_secs(PLANNER_PROBE_TIMEOUT_SECS),
                        provider.health_check(),
                    )
                    .await
                    .unwrap_or(false),
                    Err(_) => false,
                }
            }
        })
        .await;
        for dead in &probed_dead {
            shared::failover::global().record_failure(dead);
        }
        if !probed_dead.is_empty() {
            tracing::warn!(
                run_id = %run_id,
                skipped = ?probed_dead,
                chosen = ordered.first().map(String::as_str),
                "swarm: planner probe skipped dead candidate(s) before the launch"
            );
        }
        ordered
    } else {
        planner_candidates
    };

    // Planner failover: try each candidate Big Brain in order. A candidate
    // that dies with an Err turn is retried on the next one **only while
    // nothing has been delegated** — once children exist, the run's state
    // (worktrees, child sessions) belongs to that planner and a fresh one
    // would orphan it. Between attempts the failed turn's transcript rows are
    // rewound to the pre-goal state so the next planner's turn re-appends the
    // goal exactly once; a rewind failure is logged and tolerated (it costs a
    // duplicate goal row, never a wrong run).
    // Live Big Brain activities: broadcast the planner's oxloop events on the
    // same bus the per-run swarm SSE forwards, so the desktop renders the
    // planning turn as a live bubble — per-token content AND reasoning deltas
    // plus the lifecycle events (run_started, tool_*, run_completed). The
    // streaming path (not the coarse whole-turn emitter) is what produces the
    // deltas; the `AgentActivityEvent` envelope carries session/run ids (and
    // `swarm: None` — this is the Big Brain, not a child), so
    // `swarm_event_for_run` forwards these frames unchanged.
    let event_tx = state.event_tx.clone();
    let sink: runtime::agent::ActivitySink = Arc::new(move |event| {
        let message = crate::protocol::GatewayMessage::event(
            crate::protocol::events::OXLOOP_EVENT,
            serde_json::to_value(&event).unwrap_or_else(|_| serde_json::json!({})),
        );
        // Pre-serialized on publish — see crate::event_bus. Direct send
        // rather than `state.publish_bus`: oxloop.event is excluded from the
        // channel-level replay ring, so no sequence stamp is needed.
        let _ = event_tx.send(std::sync::Arc::new(crate::event_bus::BusEvent::new(
            message,
        )));
    });
    // The planner ladder cycles by the same `[agent.loop]` knobs the fleet
    // dispatch reads, so one setting governs every ladder sharing the breaker.
    let (round_policy, round_budget) = match state.config_snapshot() {
        Ok(config) => {
            let loop_config = &config.agent.loop_config;
            (
                shared::failover::RoundPolicy {
                    max_rounds: loop_config.failover_max_rounds,
                    backoff_base_seconds: loop_config.failover_backoff_base_seconds,
                    backoff_cap_seconds: loop_config.failover_backoff_cap_seconds,
                }
                .effective(),
                loop_config
                    .max_turn_seconds
                    .map(std::time::Duration::from_secs)
                    .unwrap_or(std::time::Duration::MAX),
            )
        }
        Err(_) => (
            shared::failover::RoundPolicy::default(),
            std::time::Duration::MAX,
        ),
    };
    let turn = async {
        let mut walk = shared::failover::RoundWalk::new(round_policy, round_budget);
        let mut planners_tried: Vec<String> = Vec::new();
        let mut last_error = String::new();
        loop {
            let round_started = std::time::Instant::now();
            for candidate in planner_candidates.iter() {
                planners_tried.push(candidate.clone());
                let attempt = state
                    .process_message_streaming_with_pool(
                        Arc::clone(&generation.agents),
                        session_id.clone(),
                        &user_message,
                        "api",
                        None,
                        Some(candidate),
                        sink.clone(),
                        bindings.clone(),
                        runtime::agent::AgentSeat::Planner,
                    )
                    .await;
                match attempt {
                    Ok(result) => {
                        shared::failover::global().record_success(candidate);
                        return Ok((result, planners_tried));
                    }
                    Err(error) => {
                        // One failed planner turn is provider-suspicion for the
                        // next launches too — trip the breaker so the ladder
                        // stops paying this profile's timeout bill first.
                        shared::failover::global().record_failure(candidate);
                        last_error = error.to_string();
                        tracing::warn!(
                            run_id = %run_id,
                            planner = %candidate,
                            error = %last_error,
                            "Swarm planner turn failed"
                        );
                        let delegated = !state
                            .runtime
                            .durable_runs()
                            .swarm_children(&run_id)
                            .await
                            .unwrap_or_default()
                            .is_empty();
                        if delegated {
                            tracing::warn!(
                                run_id = %run_id,
                                planner = %candidate,
                                "planner failed after delegating — not failing over"
                            );
                            return Err((last_error, planners_tried));
                        }
                        if let Err(error) = state
                            .runtime
                            .sessions()
                            .truncate_messages_from_index(&session_id, history_start)
                            .await
                        {
                            tracing::warn!(
                                run_id = %run_id,
                                error = %error,
                                "could not rewind failed planner attempt"
                            );
                        }
                    }
                }
            }
            let Some(delay) = walk.next_round(round_started.elapsed()) else {
                break;
            };
            tracing::warn!(
                run_id = %run_id,
                round = walk.round(),
                delay_secs = delay.as_secs(),
                "swarm planner ladder exhausted this round; re-walking after backoff"
            );
            tokio::time::sleep(delay).await;
        }
        Err((last_error, planners_tried))
    };
    let outcome = tokio::select! {
        biased;
        () = cancel_token.cancelled() => {
            let result = SwarmRunResult {
                status: SwarmRunStatus::Cancelled,
                content: String::new(),
                agent: planner_candidates.first().cloned(),
                tokens_used: None,
                duration_ms: started_at.elapsed().as_millis() as u64,
                error: Some("Swarm run cancelled by the operator".to_string()),
                planners_tried: Vec::new(),
                token_rollup: None,
                rollup: None,
            };
            finalize_swarm_run(&state, &session_id, &run_id, result).await;
            finish_swarm_supervisor(&state, &run_id, shared::supervisor::RunStatus::Cancelled).await;
            return;
        }
        result = turn => result,
    };

    let duration_ms = started_at.elapsed().as_millis() as u64;
    let result = match outcome {
        Ok(((agent_name, response), planners_tried)) => {
            let history = state.runtime.sessions().history(&session_id).await;
            let new_messages = history.into_iter().skip(history_start).collect::<Vec<_>>();
            // Per-child outcomes decide delivery — see `swarm_completion_error`.
            let children = state
                .runtime
                .durable_runs()
                .swarm_children(&run_id)
                .await
                .unwrap_or_default();
            if let Some(error) = swarm_completion_error(&response, &new_messages, &children) {
                SwarmRunResult {
                    status: SwarmRunStatus::Failed,
                    content: truncate_run_content(&response.content),
                    agent: agent_name,
                    tokens_used: response.tokens_used.map(|value| value as u64),
                    duration_ms,
                    error: Some(error),
                    planners_tried,
                    token_rollup: None,
                    rollup: None,
                }
            } else {
                let mut content = truncate_run_content(&response.content);
                if planner_delegation_results(&new_messages).is_empty() {
                    content.push_str(
                        "\n\n[no delegation: the planner completed the goal directly after \
                         verifying the workspace — verified no-op, not a failed launch]",
                    );
                }
                SwarmRunResult {
                    status: SwarmRunStatus::Completed,
                    content,
                    agent: agent_name,
                    tokens_used: response.tokens_used.map(|value| value as u64),
                    duration_ms,
                    error: None,
                    planners_tried,
                    token_rollup: None,
                    rollup: None,
                }
            }
        }
        Err((error, planners_tried)) => {
            let attempts = planners_tried.join(", ");
            // Fold workspace reality into the failure: children that completed
            // and planner file-mutations stay visible even when the planning
            // turn itself died (provider death mid-run, budget exhaustion).
            let children = state
                .runtime
                .durable_runs()
                .swarm_children(&run_id)
                .await
                .unwrap_or_default();
            let new_messages = state
                .runtime
                .sessions()
                .history(&session_id)
                .await
                .into_iter()
                .skip(history_start)
                .collect::<Vec<_>>();
            SwarmRunResult {
                status: SwarmRunStatus::Failed,
                content: String::new(),
                agent: planner_candidates.first().cloned(),
                tokens_used: None,
                duration_ms,
                error: Some(fold_failure_reality(
                    format!("{error} (planners tried: {attempts})"),
                    &new_messages,
                    &children,
                )),
                planners_tried,
                token_rollup: None,
                rollup: None,
            }
        }
    };
    let status = match result.status {
        SwarmRunStatus::Completed => shared::supervisor::RunStatus::Completed,
        SwarmRunStatus::Cancelled => shared::supervisor::RunStatus::Cancelled,
        _ => shared::supervisor::RunStatus::Failed,
    };
    // Sticky planner (see `pin_planner` at the launch site): record the Big
    // Brain that actually ran as the session's selected agent so the next
    // launch on this session resolves deterministically to it instead of
    // drifting to the alphabetical-first candidate. Only on completion — a
    // failed or cancelled run must not make its planner sticky — and only
    // when the operator didn't dictate the planner for this launch.
    // Best-effort: a metadata write failure never changes the run result.
    if status == shared::supervisor::RunStatus::Completed && pin_planner {
        if let Some(planner) = result.agent.as_deref() {
            match state
                .runtime
                .sessions()
                .set_agent(&session_id, Some(planner))
                .await
            {
                Ok(_) => {
                    tracing::info!(
                        session = %session_id,
                        planner,
                        "swarm: pinned successful planner to session"
                    );
                }
                Err(error) => {
                    tracing::warn!(
                        ?error,
                        session = %session_id,
                        planner,
                        "swarm: failed to pin planner to session"
                    );
                }
            }
        }
    }
    finalize_swarm_run(&state, &session_id, &run_id, result).await;
    finish_swarm_supervisor(&state, &run_id, status).await;
}

async fn finish_swarm_supervisor(
    state: &TransportState,
    run_id: &str,
    status: shared::supervisor::RunStatus,
) {
    let _ = state.runtime.runs().transition(run_id, status).await;
    let _ = state.runtime.runs().remove(run_id).await;
}

async fn finalize_swarm_run(
    state: &TransportState,
    session_id: &str,
    run_id: &str,
    mut result: SwarmRunResult,
) {
    // Token rollup (Phase 3b): attach the planner+child usage totals to the
    // persisted result so the next cost audit is a single query. Computed for
    // every terminal path — a failed launch's burn is the number worth
    // auditing. Best-effort: a rollup failure never changes the run result.
    // The join lives on the typed run service (`RunService::
    // swarm_token_rollup`) — the transport adapter never queries the Store.
    // The configured run budget (`[swarm] max_total_tokens`) rides along as
    // the used-vs-limit annotation when set.
    let max_total_tokens = state
        .config_snapshot()
        .ok()
        .and_then(|config| config.swarm.max_total_tokens);
    result.token_rollup = state
        .runtime
        .durable_runs()
        .swarm_token_rollup(session_id, run_id, max_total_tokens)
        .await;
    // Mechanics rollup (F-SWARM-02): the launch's wave-board uptake, child
    // outcomes, and final AIMD flow — the durable counterpart of the settle
    // tracing, so the next mechanics audit is a single read of the persisted
    // result. Best-effort like the token rollup.
    result.rollup = state
        .runtime
        .durable_runs()
        .swarm_run_rollup(session_id, run_id)
        .await;
    let status = result.status;
    let result_json = serde_json::to_string(&result).ok();
    let _ = state
        .runtime
        .durable_runs()
        .update_swarm_run_status(
            run_id,
            status.as_str(),
            Some(&chrono::Utc::now()),
            result_json.as_deref(),
            result.error.as_deref(),
        )
        .await;
    // No ghost seats even when no client ever re-reads this run: reconcile the
    // child rows now that the run is terminal. A child that outlived its
    // planner still holds a supervisor ticket and keeps its card; every seat
    // with no live child run settles here instead of waiting for a poll.
    if let Ok(mut children) = state.runtime.durable_runs().swarm_children(run_id).await {
        settle_orphaned_children(state, run_id, &mut children).await;
    }
    let _ = state.runtime.events().emit(shared::events::RuntimeEvent {
        sequence: 0,
        occurred_at: chrono::Utc::now(),
        session_id: Some(session_id.to_string()),
        run_id: Some(run_id.to_string()),
        payload: shared::events::RuntimeEventPayload::RunTerminal(shared::events::RunTerminal {
            run_id: run_id.to_string(),
            kind: "swarm".to_string(),
            status: status.as_str().to_string(),
            tokens_used: result.tokens_used,
            duration_ms: result.duration_ms,
            error: result.error,
        }),
    });
}

fn truncate_run_content(content: &str) -> String {
    const MAX: usize = 64 * 1024;
    if content.len() <= MAX {
        return content.to_string();
    }
    let mut end = MAX;
    while end > 0 && !content.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…[truncated]", &content[..end])
}

pub(super) fn swarm_completion_error(
    response: &shared::types::AgentResponse,
    messages: &[runtime::memory::Message],
    children: &[runtime::memory::sqlite::SwarmChildRow],
) -> Option<String> {
    if response.tokens_used.is_none() {
        return Some(
            "The planner exhausted its iteration budget before completing the swarm. Increase its Iterations setting and retry."
                .to_string(),
        );
    }
    let delegation_results = planner_delegation_results(messages);
    if delegation_results.is_empty() {
        // A planner that verified the workspace and found nothing to delegate
        // is a legitimate terminal — the /goal-continuation shape: re-launching
        // a swarm on a session whose pinned objective is already met must
        // complete, not fail (live: an audit-only continuation produced a full
        // verification transcript and was stamped failed by this check). The
        // lazy-planner failure mode this guard exists for answers immediately
        // without touching tools; require real tool activity before trusting
        // the no-op. The caller annotates the result so the operator can see
        // the run delegated nothing on purpose.
        if planner_verification_steps(messages) >= MIN_VERIFIED_NOOP_TOOL_STEPS {
            return None;
        }
        return Some(
            "The planner completed without delegating any work. Choose a tool-capable model profile and retry."
                .to_string(),
        );
    }
    // A batched `swarm_spawn` marks its whole tool result errored when ANY
    // child in the wave fails, so the wave-level `error` flag cannot decide
    // the run: with a single batched call, "all delegation results errored"
    // is trivially true the moment one child dies — even when its siblings
    // delivered and the planner recovered the gap itself (verified live:
    // a 7-of-8 run with full recovery still terminal-failed). Decide on the
    // persisted per-child rows instead: the run failed to deliver only when
    // no child reached `completed`. Failed children stay visible per-child
    // in the snapshot; an empty `children` read (rows missing) falls back to
    // the old wave-level check.
    let any_child_completed = children.iter().any(|child| child.status == "completed");
    if !any_child_completed
        && delegation_results
            .iter()
            .all(|result| result.error.is_some())
    {
        let error = delegation_results
            .iter()
            .find_map(|result| result.error.as_deref())
            .unwrap_or("every delegated child failed");
        return Some(fold_failure_reality(
            format!("The swarm did not complete a child successfully: {error}"),
            messages,
            children,
        ));
    }
    None
}

/// File-mutating tool calls in the run's new transcript slice. The
/// finalize-vs-reality signal: a run whose verdict is failure may still have
/// moved the workspace (live: a planner recovered from a dead child by
/// building the deliverable itself, and the run still read as a bare
/// failure). The workspace delta is data on the summary, not something the
/// operator discovers by inspecting the tree.
fn count_planner_file_mutations(messages: &[runtime::memory::Message]) -> usize {
    const MUTATING_TOOLS: [&str; 4] = ["workspace_patch", "edit", "write", "apply_patch"];
    messages
        .iter()
        .flat_map(|message| message.tool_calls.iter().flatten())
        .filter(|call| MUTATING_TOOLS.contains(&call.name.as_str()))
        .count()
}

/// The delivered-work clause appended to a failing run's error: per-child
/// outcomes (applied commits) when any child completed, plus the planner's
/// own file-mutation count — so a "failed but delivered" run reads as such.
pub(super) fn fold_failure_reality(
    error: String,
    messages: &[runtime::memory::Message],
    children: &[runtime::memory::sqlite::SwarmChildRow],
) -> String {
    let mut clauses: Vec<String> = Vec::new();
    let delivered: Vec<String> = children
        .iter()
        .filter(|child| child.status == "completed")
        .map(|child| match child.artifact_commit.as_deref() {
            Some(commit) => format!("'{}' (commit {commit})", child.specialist),
            None => format!("'{}'", child.specialist),
        })
        .collect();
    if !delivered.is_empty() {
        clauses.push(format!(
            "reality check: {} child(ren) DID complete ({})",
            delivered.len(),
            delivered.join(", ")
        ));
    }
    let mutations = count_planner_file_mutations(messages);
    if mutations > 0 {
        clauses.push(format!(
            "the transcript records {mutations} file-mutation tool call(s) by the planner — \
             inspect the workspace before relaunching; the goal may have landed"
        ));
    }
    if clauses.is_empty() {
        return error;
    }
    format!("{error} — {}", clauses.join("; "))
}

/// Tool results from `swarm_spawn` calls in the run's new transcript slice —
/// the delegation record.
fn planner_delegation_results(
    messages: &[runtime::memory::Message],
) -> Vec<&shared::types::ToolResult> {
    messages
        .iter()
        .flat_map(|message| message.tool_results.iter().flatten())
        .filter(|result| result.tool_name == "swarm_spawn")
        .collect::<Vec<_>>()
}

/// Total tool results the planner produced this run — the verification-activity
/// signal for the verified no-op check.
fn planner_verification_steps(messages: &[runtime::memory::Message]) -> usize {
    messages
        .iter()
        .flat_map(|message| message.tool_results.iter().flatten())
        .count()
}

/// A planner that answered without touching tools is the failure mode the
/// no-delegation guard exists for; anything at or above this many tool steps
/// counts as a verified no-op (the planner inspected the workspace and
/// legitimately had nothing to delegate).
pub(super) const MIN_VERIFIED_NOOP_TOOL_STEPS: usize = 3;

fn emit_swarm_terminal(
    state: &TransportState,
    session_id: &str,
    run_id: &str,
    status: &str,
    tokens_used: Option<u64>,
    duration_ms: u64,
    error: Option<&str>,
) {
    let _ = state.runtime.events().emit(shared::events::RuntimeEvent {
        sequence: 0,
        occurred_at: chrono::Utc::now(),
        session_id: Some(session_id.to_string()),
        run_id: Some(run_id.to_string()),
        payload: shared::events::RuntimeEventPayload::RunTerminal(shared::events::RunTerminal {
            run_id: run_id.to_string(),
            kind: "swarm".to_string(),
            status: status.to_string(),
            tokens_used,
            duration_ms,
            error: error.map(ToString::to_string),
        }),
    });
}

pub(super) fn swarm_event_for_session(
    message: &crate::protocol::GatewayMessage,
    session_id: &str,
) -> Option<bool> {
    let crate::protocol::GatewayMessage::Event(event) = message;
    let name = event.name.as_str();
    if name != crate::protocol::events::SWARM_PROGRESS
        && name != crate::protocol::events::SWARM_COMPLETED
        && name != crate::protocol::events::SWARM_WAVE_NOTE
    {
        return None;
    }
    let event_session = event
        .data
        .get("session_id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    // Only the explicit completed frame is terminal; a wave note never ends
    // the stream.
    (event_session == session_id).then_some(name == crate::protocol::events::SWARM_COMPLETED)
}

/// The planner prompt's roster block. A single-entry roster collapses to a
/// plain "all workers run X" line (roster honesty — the planner has no bench
/// to choose from and should scope task size accordingly); multiple entries
/// list one line per worker profile.
fn planner_roster(worker_pool: &[(String, String)]) -> String {
    if worker_pool.len() == 1 {
        let (id, model) = &worker_pool[0];
        format!("All workers run {} using model {}", id, model)
    } else {
        worker_pool
            .iter()
            .map(|(id, model)| format!("- {} using model {}", id, model))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn swarm_event_for_run(
    message: &crate::protocol::GatewayMessage,
    session_id: &str,
    run_id: &str,
) -> Option<bool> {
    let crate::protocol::GatewayMessage::Event(event) = message;
    let name = event.name.as_str();
    let is_swarm_event = name == crate::protocol::events::SWARM_PROGRESS
        || name == crate::protocol::events::SWARM_COMPLETED
        || name == crate::protocol::events::SWARM_WAVE_NOTE;
    let is_agent_event = name == "oxloop.event" || name == "agent.activity";
    if !is_swarm_event && !is_agent_event {
        return None;
    }
    let is_terminal = name == crate::protocol::events::SWARM_COMPLETED;
    // Parent-owned frames (the planner's own envelopes, wave notes for this
    // run) carry the parent session id and the swarm run id directly.
    let event_session = event
        .data
        .get("session_id")
        .and_then(serde_json::Value::as_str);
    if event_session == Some(session_id) {
        let event_run = event
            .data
            .get("swarm_run_id")
            .or_else(|| event.data.get("run_id"))
            .and_then(serde_json::Value::as_str);
        return if event_run == Some(run_id) {
            Some(is_terminal)
        } else {
            None
        };
    }
    // Child frames carry the CHILD's session id, but the envelope's
    // SwarmChildRef stamps the swarm run id — route them to the run's stream
    // so the banner's child cards fold live tool timelines. A child frame is
    // never the terminal frame.
    let child_swarm_run = event
        .data
        .get("swarm")
        .and_then(|swarm| swarm.get("swarm_run_id"))
        .and_then(serde_json::Value::as_str);
    if child_swarm_run == Some(run_id) {
        return Some(false);
    }
    None
}

pub(super) async fn swarm_progress_stream(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    if !state.runtime.sessions().exists(&session_id).await {
        return session_not_found(&session_id);
    }
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(64);
    let mut bus = state.event_tx.subscribe();
    let session = session_id.clone();
    tokio::spawn(async move {
        loop {
            // Lagged (the shared ring wrapped while this subscriber was
            // slow) must not end the stream: skipped events are lost, but
            // the connection stays live and everything after still flows —
            // a dropped token delta self-heals from the persisted transcript
            // at finalize, a dead stream does not.
            let message = match bus.recv().await {
                Ok(message) => message,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::warn!(skipped, session_id = %session, "event stream lagged; skipped events lost, stream continues");
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            };
            let Some(terminal) = swarm_event_for_session(&message.message, &session) else {
                continue;
            };
            let event = message.event();
            // Pre-serialized by the publisher — see crate::event_bus.
            if tx
                .send(Ok(Event::default()
                    .event(event.name.as_str())
                    .data(&message.data_json)))
                .await
                .is_err()
            {
                break;
            }
            if terminal {
                break;
            }
        }
    });
    Sse::new(ReceiverStream::new(rx))
        .keep_alive(KeepAlive::default())
        .into_response()
}

fn is_terminal_swarm_run_status(status: &str) -> bool {
    matches!(status, "completed" | "failed" | "cancelled" | "interrupted")
}

/// Build the same `swarm.completed` wire payload the live terminal mapper
/// emits, using the durable row as the source of truth. A late subscriber
/// (or one attaching while the terminal transition commits) gets one valid
/// terminal frame instead of waiting forever for an event that already fired.
fn durable_terminal_event(
    session_id: &str,
    run_id: &str,
    status: &str,
    result_json: Option<&str>,
    error: Option<&str>,
) -> Event {
    let result = result_json.and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok());
    let tokens_used = result
        .as_ref()
        .and_then(|value| value.get("tokens_used"))
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let duration_ms = result
        .as_ref()
        .and_then(|value| value.get("duration_ms"))
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let payload = serde_json::json!({
        "session_id": session_id,
        "swarm_run_id": run_id,
        "status": status,
        "tokens_used": tokens_used,
        "duration_ms": duration_ms,
        "error": error,
    });
    Event::default()
        .event(crate::protocol::events::SWARM_COMPLETED)
        .data(serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string()))
}

fn swarm_run_event_response(
    bus: tokio::sync::broadcast::Receiver<std::sync::Arc<crate::event_bus::BusEvent>>,
    session: String,
    run: String,
    terminal: Option<Event>,
) -> Response {
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(64);
    if let Some(terminal) = terminal {
        tokio::spawn(async move {
            let _ = tx.send(Ok(terminal)).await;
        });
    } else {
        let mut bus = bus;
        tokio::spawn(async move {
            loop {
                // Lagged (the shared ring wrapped while this subscriber was
                // slow) must not end the stream: skipped events are lost, but
                // the connection stays live and everything after still flows —
                // a dropped token delta self-heals from the persisted transcript
                // at finalize, a dead stream does not.
                let message = match bus.recv().await {
                    Ok(message) => message,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::warn!(skipped, session_id = %session, "event stream lagged; skipped events lost, stream continues");
                        continue;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                let Some(is_terminal) = swarm_event_for_run(&message.message, &session, &run)
                else {
                    continue;
                };
                let event = message.event();
                // Pre-serialized by the publisher — see crate::event_bus.
                if tx
                    .send(Ok(Event::default()
                        .event(event.name.as_str())
                        .data(&message.data_json)))
                    .await
                    .is_err()
                {
                    break;
                }
                if is_terminal {
                    break;
                }
            }
        });
    }
    Sse::new(ReceiverStream::new(rx))
        .keep_alive(KeepAlive::default())
        .into_response()
}

pub(super) async fn swarm_run_events_stream(
    State(state): State<TransportState>,
    Path((session_id, run_id)): Path<(String, String)>,
) -> Response {
    if !state.runtime.sessions().exists(&session_id).await {
        return session_not_found(&session_id);
    }
    // Subscribe before the durable snapshot: an event emitted while we read
    // the row is buffered for the live loop, and an already terminal row
    // supplies its own terminal frame when no live listener caught it.
    let bus = state.event_tx.subscribe();
    let row = match state.runtime.durable_runs().swarm_run(&run_id).await {
        Ok(Some(row)) if row.session_id == session_id => row,
        Ok(_) => return json_not_found("Swarm run", &run_id),
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    let terminal = is_terminal_swarm_run_status(&row.status).then(|| {
        durable_terminal_event(
            &session_id,
            &run_id,
            &row.status,
            row.result_json.as_deref(),
            row.error.as_deref(),
        )
    });
    swarm_run_event_response(bus, session_id, run_id, terminal)
}

fn swarm_settings_payload(swarm: &config::SwarmConfig) -> serde_json::Value {
    serde_json::json!({
        "default_on": swarm.default_on,
        "default_workers": swarm.default_workers,
        "max_workers": swarm.max_workers,
        "default_approval_policy": match swarm.default_approval_policy {
            config::ApprovalPolicy::Prompt => "prompt",
            config::ApprovalPolicy::Workspace => "workspace",
            config::ApprovalPolicy::Unattended => "unattended",
        },
        "preserve_worktrees": swarm.preserve_worktrees,
        "child_channel": swarm.child_channel,
        // `null` = the child follows its worker profile's own budget (the
        // model's number); a number is the operator's override.
        "max_iterations": swarm.max_iterations,
        "max_waves": swarm.max_waves,
        "child_wall_clock_seconds": swarm.child_wall_clock_seconds,
        "wave_retention": swarm.wave_retention,
        "planner_probe": swarm.planner_probe,
        "worker_probe": swarm.worker_probe,
    })
}

pub(super) async fn get_swarm_settings(State(state): State<TransportState>) -> Response {
    if !state.runtime.generation().config.swarm.enabled {
        return json_feature_disabled("swarm");
    }
    match state.config_snapshot() {
        Ok(config) => json_value(swarm_settings_payload(&config.swarm)),
        Err(error) => json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct SwarmSettingsRequest {
    default_on: Option<bool>,
    default_workers: Option<u32>,
    max_workers: Option<u32>,
    default_approval_policy: Option<String>,
    preserve_worktrees: Option<bool>,
    child_channel: Option<bool>,
    /// `0` clears the override (back to the model's own budget).
    max_iterations: Option<u64>,
    max_waves: Option<usize>,
    child_wall_clock_seconds: Option<u64>,
    wave_retention: Option<usize>,
    planner_probe: Option<bool>,
    worker_probe: Option<bool>,
}

pub(super) async fn update_swarm_settings(
    State(state): State<TransportState>,
    Json(req): Json<SwarmSettingsRequest>,
) -> Response {
    if !state.runtime.generation().config.swarm.enabled {
        return json_feature_disabled("swarm");
    }
    let mut config = match state.config_snapshot() {
        Ok(config) => config,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    if let Some(value) = req.default_on {
        config.swarm.default_on = value;
    }
    if let Some(value) = req.default_workers {
        config.swarm.default_workers = value;
    }
    if let Some(value) = req.max_workers {
        config.swarm.max_workers = value;
    }
    if let Some(value) = req.default_approval_policy {
        config.swarm.default_approval_policy = match value.as_str() {
            "prompt" => config::ApprovalPolicy::Prompt,
            "workspace" => config::ApprovalPolicy::Workspace,
            "unattended" => config::ApprovalPolicy::Unattended,
            other => {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    format!(
                    "default_approval_policy must be one of prompt|workspace|unattended, got '{}'",
                    other
                ),
                )
            }
        };
    }
    if let Some(value) = req.preserve_worktrees {
        config.swarm.preserve_worktrees = value;
    }
    if let Some(value) = req.child_channel {
        config.swarm.child_channel = value;
    }
    // `0` clears the override rather than capping every child at zero turns:
    // the dial's empty state is "let the model's own budget decide".
    if let Some(value) = req.max_iterations {
        config.swarm.max_iterations = (value > 0).then_some(value);
    }
    if let Some(value) = req.max_waves {
        config.swarm.max_waves = value;
    }
    if let Some(value) = req.child_wall_clock_seconds {
        config.swarm.child_wall_clock_seconds = value;
    }
    if let Some(value) = req.wave_retention {
        config.swarm.wave_retention = value;
    }
    if let Some(value) = req.planner_probe {
        config.swarm.planner_probe = value;
    }
    if let Some(value) = req.worker_probe {
        config.swarm.worker_probe = value;
    }
    match state.apply_config(config).await {
        Ok(()) => match state.config_snapshot() {
            Ok(config) => json_value(swarm_settings_payload(&config.swarm)),
            Err(error) => json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
        },
        Err(error) => json_error(StatusCode::BAD_REQUEST, error.to_string()),
    }
}

/// Build the `children` array for a run snapshot. `pending_approvals` maps
/// child_index → derived approval JSON: the live `agent_command_approvals`
/// row for that child's session (broker truth — the row exists before the
/// activity event is emitted), NOT the client-echoed `pending_approval_json`
/// column. The per-run SSE is live-only, so a child whose approval fired
/// before the subscription attached (or whose `approval_resolved` was lost)
/// is recovered by the 3s snapshot poll: the card appears while the row is
/// pending and disappears the moment it resolves, from any process.
fn children_json(
    children: Vec<runtime::memory::sqlite::SwarmChildRow>,
    pending_approvals: std::collections::HashMap<i64, serde_json::Value>,
) -> Vec<serde_json::Value> {
    children
        .into_iter()
        .map(|child| {
            serde_json::json!({
                "child_index": child.child_index,
                "child_session_id": child.child_session_id,
                "wave_index": child.wave_index,
                "specialist": child.specialist,
                "task": child.task,
                "status": child.status,
                "integration_state": child.integration_state,
                "tool_timeline": child.tool_timeline_json.as_deref()
                    .and_then(|value| serde_json::from_str::<serde_json::Value>(value).ok()),
                "pending_approval": pending_approvals.get(&child.child_index).cloned(),
            })
        })
        .collect()
}

/// Derive each live child's pending approval from the authoritative broker
/// row, shaped to the frontend's `pendingApproval` contract (camelCase keys
/// from the `approval_requested` activity reducer, plus snake_case aliases
/// the snapshot hydration prefers). Terminal children are skipped: a card on
/// a finished child can't be actioned usefully (the runner is gone).
async fn derive_pending_approvals(
    state: &TransportState,
    children: &[runtime::memory::sqlite::SwarmChildRow],
) -> std::collections::HashMap<i64, serde_json::Value> {
    let mut derived = std::collections::HashMap::new();
    for child in children {
        if child.status != "started" {
            continue;
        }
        let pending = state
            .runtime
            .approvals()
            .pending_command_approvals(&child.child_session_id)
            .await;
        let Some(approval) = pending.first() else {
            continue;
        };
        derived.insert(
            child.child_index,
            serde_json::json!({
                "approvalId": approval.id,
                "approval_id": approval.id,
                "toolCallId": approval.tool_call_id,
                "toolName": approval.tool_name,
                "preview": approval.command,
                "argumentsJson": approval.arguments_json,
                "childSessionId": child.child_session_id,
                "child_session_id": child.child_session_id,
            }),
        );
    }
    derived
}

pub(super) fn result_json_value(raw: Option<&str>) -> Option<serde_json::Value> {
    let value = serde_json::from_str::<serde_json::Value>(raw?).ok()?;
    let object = value.as_object()?;
    (object.contains_key("content")
        && object.contains_key("agent")
        && object.contains_key("tokens_used")
        && object.contains_key("duration_ms"))
    .then_some(value)
}

fn supervisor_status(snapshot: Option<&shared::supervisor::RunSnapshot>) -> Option<&'static str> {
    snapshot.map(|snapshot| match snapshot.status {
        shared::supervisor::RunStatus::Queued => "queued",
        shared::supervisor::RunStatus::Running => "running",
        shared::supervisor::RunStatus::Paused => "paused",
        shared::supervisor::RunStatus::Completed => "completed",
        shared::supervisor::RunStatus::Failed => "failed",
        shared::supervisor::RunStatus::Cancelled => "cancelled",
        shared::supervisor::RunStatus::Interrupted => "interrupted",
        shared::supervisor::RunStatus::TimedOut => "timed_out",
    })
}

pub(super) async fn list_swarm_runs(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    if !state.runtime.sessions().exists(&session_id).await {
        return session_not_found(&session_id);
    }
    match state
        .runtime
        .durable_runs()
        .swarm_runs_for_session(&session_id, 20)
        .await
    {
        Ok(rows) => json_value(serde_json::json!({
            "session_id": session_id,
            "runs": rows.into_iter().map(|row| serde_json::json!({
                "swarm_run_id": row.run_id,
                "session_id": row.session_id,
                "goal": row.goal,
                "status": row.status,
                "worker_count": row.worker_count,
                "approval_policy": row.approval_policy,
                "started_at": row.started_at,
                "finished_at": row.finished_at,
                "error": row.error,
            })).collect::<Vec<_>>(),
        })),
        Err(error) => json_error_message(error),
    }
}

pub(super) async fn get_swarm_run(
    State(state): State<TransportState>,
    Path((session_id, run_id)): Path<(String, String)>,
) -> Response {
    let row = match state.runtime.durable_runs().swarm_run(&run_id).await {
        Ok(Some(row)) if row.session_id == session_id => row,
        Ok(_) => return json_not_found("Swarm run", &run_id),
        Err(error) => return json_error_message(error),
    };
    let snapshot = match state.runtime.runs().snapshot(&run_id).await {
        Ok(snapshot) => snapshot,
        Err(error) => return json_error_message(error),
    };
    let status = supervisor_status(snapshot.as_ref()).unwrap_or(row.status.as_str());
    // Approvals are only actionable while the run is live: a terminal run's
    // children are gone (or were cancelled by shutdown), so a stranded pending
    // broker row must not surface a card whose Approve click resolves into
    // the void. The row times out on its own (APPROVAL_TIMEOUT).
    let run_active = !matches!(
        status,
        "completed" | "failed" | "cancelled" | "interrupted" | "timed_out"
    );
    // No ghost cards: a `started` seat is a claim that a child run stands
    // behind it. Reconcile each such row against the supervisor's live runs
    // before the grid is served — a card must not outlive the child it claims
    // to show (observed live: a dead parent's board drew three live children
    // while nothing was running). The card's run is the CHILD's own, so a live
    // child of a dead planner keeps its card: that is the wave-lifetime
    // contract, not a ghost.
    let mut children = match state.runtime.durable_runs().swarm_children(&run_id).await {
        Ok(children) => children,
        Err(error) => return json_error_message(error),
    };
    // No ghost cards — but only once the run is terminal: while a planner turn
    // is live, a `started` seat may be mid-launch (its child session exists a
    // beat before its run registers), so settling then would wipe a real card.
    // After the run ends, a seat with no live child run is a ghost; a child that
    // outlived its planner keeps its ticket and its card.
    if !run_active && settle_orphaned_children(&state, &run_id, &mut children).await {
        children = match state.runtime.durable_runs().swarm_children(&run_id).await {
            Ok(children) => children,
            Err(error) => return json_error_message(error),
        };
    }
    let pending_approvals = if run_active {
        derive_pending_approvals(&state, &children).await
    } else {
        std::collections::HashMap::new()
    };
    let children = children_json(children, pending_approvals);
    // R28: the row's `error` field is run data (the cancellation/failure
    // reason), not an HTTP error — `json_value` would infer 400 from it for
    // every failed/cancelled run, breaking the desktop poll fallback's
    // terminal finalize. The snapshot is a success response, always 200.
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "swarm_run_id": row.run_id,
            "session_id": row.session_id,
            "goal": row.goal,
            "status": status,
            "worker_count": row.worker_count,
            "approval_policy": row.approval_policy,
            "started_at": row.started_at,
            "finished_at": row.finished_at,
            "result": result_json_value(row.result_json.as_deref()),
            "error": row.error,
            "children": children,
        })),
    )
        .into_response()
}

/// Settle every `started` seat whose child session has no live run, returning
/// whether anything moved (the caller re-reads the rows so the response shows
/// the settled statuses).
///
/// Callers invoke this only once the RUN is terminal: while a planner turn is
/// live, a `started` seat may simply be mid-launch (its child session exists a
/// beat before its run registers), so settling there would wipe a real card.
/// After the run ends, a seat with no supervisor ticket is a ghost — either it
/// never started or its child died — while a child that outlived its planner
/// still holds a ticket and keeps its card (the wave-lifetime contract).
///
/// An unreadable registry settles nothing: a false "orphaned" verdict must not
/// wipe a live wave's cards.
async fn settle_orphaned_children(
    state: &TransportState,
    run_id: &str,
    children: &mut [runtime::memory::sqlite::SwarmChildRow],
) -> bool {
    let live: std::collections::HashSet<String> = match state.runtime.runs().active_runs().await {
        Ok(runs) => runs
            .into_iter()
            .filter_map(|run| run.ticket.session_id)
            .collect(),
        Err(_) => return false,
    };
    let mut settled = false;
    for child in children.iter().filter(|child| child.status == "started") {
        if live.contains(&child.child_session_id) {
            continue;
        }
        match state
            .runtime
            .durable_runs()
            .settle_swarm_child(run_id, child.child_index, "failed")
            .await
        {
            Ok(moved) if moved > 0 => settled = true,
            Ok(_) => {}
            Err(error) => tracing::warn!(
                %error,
                run_id,
                child_index = child.child_index,
                "swarm: failed to settle an orphaned child seat for the wave grid"
            ),
        }
    }
    settled
}

pub(super) async fn cancel_swarm_run(
    State(state): State<TransportState>,
    Path((session_id, run_id)): Path<(String, String)>,
) -> Response {
    let row = match state.runtime.durable_runs().swarm_run(&run_id).await {
        Ok(Some(row)) if row.session_id == session_id => row,
        Ok(_) => return json_not_found("Swarm run", &run_id),
        Err(error) => return json_error_message(error),
    };
    let status = match row.status.as_str() {
        "queued" => SwarmRunStatus::Queued,
        "running" => SwarmRunStatus::Running,
        "completed" => SwarmRunStatus::Completed,
        "failed" => SwarmRunStatus::Failed,
        "cancelled" => SwarmRunStatus::Cancelled,
        "interrupted" => SwarmRunStatus::Interrupted,
        _ => SwarmRunStatus::Failed,
    };
    if status.is_terminal() {
        return json_value(serde_json::json!({
            "swarm_run_id": run_id,
            "session_id": session_id,
            "status": status.as_str(),
        }));
    }

    let live = state.runtime.runs().snapshot(&run_id).await.unwrap_or(None);
    if live.is_some() {
        if let Err(error) = state.runtime.runs().cancel(&run_id, None).await {
            return json_error(StatusCode::CONFLICT, error.to_string());
        }
    } else {
        let now = chrono::Utc::now();
        if let Err(error) = state
            .runtime
            .durable_runs()
            .update_swarm_run_status(
                &run_id,
                "cancelled",
                Some(&now),
                None,
                Some("Swarm run cancelled by the operator"),
            )
            .await
        {
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string());
        }
        emit_swarm_terminal(
            &state,
            &session_id,
            &run_id,
            "cancelled",
            None,
            0,
            Some("Swarm run cancelled by the operator"),
        );
    }
    json_value(serde_json::json!({
        "swarm_run_id": run_id,
        "session_id": session_id,
        "status": "cancelled",
    }))
}

/// The operator's READ side of the wave board: live waves merged with the
/// durable trail (see `SwarmFactory::wave_board_with_history`), keyed by the
/// true wave index. Empty `waves` is a valid polled state (no wave in flight
/// — the registry drops a finished wave's board), never a 404; the desktop
/// polls this while a swarm banner is live. Sibling notes (file claims,
/// interface contracts) and the operator's notes (`operator (steer)` /
/// `operator` authors) land here.
pub(super) async fn get_wave_board(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    if !state.runtime.sessions().exists(&session_id).await {
        return session_not_found(&session_id);
    }
    let (waves, historical) = match state
        .runtime
        .generation()
        .swarm
        .wave_board_with_history(&session_id)
        .await
    {
        Ok(board) => board,
        // Fail loud (the #728 instinct): a store failure is not an empty
        // board — an operator would read "no trail" over a broken read.
        Err(error) => return json_error_message(error),
    };
    json_value(serde_json::json!({
        "session_id": session_id,
        // `historical`: no wave is live — these waves are the durable trail
        // persisted at each wave's drain, keyed by the historical wave index
        // (vs the live snapshot's true wave index). Additive; clients that
        // ignore it see the same `waves` shape as before.
        "historical": historical,
        "waves": waves
            .into_iter()
            .map(|board| serde_json::json!({
                "wave": board.wave,
                "notes": board.notes,
            }))
            .collect::<Vec<_>>(),
    }))
}

#[derive(Debug, Deserialize)]
pub(super) struct WaveBoardPostRequest {
    pub message: String,
    /// The author label the note carries. Only `"operator"` is accepted —
    /// the operator writing through this route is steering the wave, not
    /// impersonating a worker; the steering path uses its own
    /// `operator (steer)` label.
    #[serde(default)]
    pub author: Option<String>,
}

/// The operator's WRITE side of the wave board: post a note directly onto
/// every live wave of the session WITHOUT a transcript append or a planner
/// turn — the lightweight mid-wave control (the `inject` steer is the heavy
/// one: it also queues the next planner turn). The note reaches children
/// through the same paths as any board note (their `swarm_channel` reads and
/// the runner's iteration-boundary injection). One `swarm.wave_note` event is
/// emitted per landing so live clients fold the note into the board feed
/// without a poll.
pub(super) async fn post_wave_board_note(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<WaveBoardPostRequest>,
) -> Response {
    if !state.runtime.sessions().exists(&session_id).await {
        return session_not_found(&session_id);
    }
    let message = req.message.trim();
    if message.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "Board note must not be empty");
    }
    if req.author.is_some_and(|author| author != "operator") {
        return json_error(
            StatusCode::BAD_REQUEST,
            "author must be \"operator\" — worker labels are host-assigned",
        );
    }
    let landings = state
        .runtime
        .generation()
        .swarm
        .post_operator_wave_note(&session_id, message)
        .await;
    emit_wave_note_events(&state, &session_id, &landings);
    json_value(serde_json::json!({
        "session_id": session_id,
        "posted": !landings.is_empty(),
        "landings": landings
            .iter()
            .map(|landing| serde_json::json!({
                "swarm_run_id": landing.swarm_run_id,
                "wave": landing.wave_index,
                "note": landing.note,
            }))
            .collect::<Vec<_>>(),
    }))
}

/// Broadcast one `swarm.wave_note` gateway event per landing. Shared by the
/// direct board post (above) and both steer paths in `messaging.rs`, so every
/// route an operator note can enter emits the same live event shape.
pub(super) fn emit_wave_note_events(
    state: &TransportState,
    session_id: &str,
    landings: &[runtime::swarm::OperatorNoteLanding],
) {
    for landing in landings {
        let message = crate::protocol::GatewayMessage::event(
            crate::protocol::events::SWARM_WAVE_NOTE,
            serde_json::json!({
                "session_id": session_id,
                "swarm_run_id": landing.swarm_run_id,
                "wave": landing.wave_index,
                "note": landing.note,
            }),
        );
        state.publish_bus(message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `0` is the Providers screen's "no turn limit", not a zero budget: a
    /// planner carrying it can plan, spawn a wave, and integrate, so both the
    /// launch guard and the failover ladder accept it — reading it as a zero
    /// budget disables Save/launch for every unbounded profile. A 1-turn
    /// planner, which cannot delegate, stays refused.
    #[test]
    fn planner_turn_budget_accepts_no_limit_and_refuses_a_single_turn() {
        assert!(planner_turn_budget_ok(0), "0 means no turn limit");
        assert!(!planner_turn_budget_ok(1), "one turn cannot delegate");
        assert!(planner_turn_budget_ok(2));
        assert!(planner_turn_budget_ok(1234));
    }

    /// A minimal but wire-exact parent activity envelope: the shape the
    /// streaming planner sink serializes (`swarm: null` — the Big Brain is
    /// not a child; session + run = the parent session and the swarm run).
    fn parent_activity_envelope(session: &str, run: &str, activity: serde_json::Value) -> Vec<u8> {
        serde_json::to_vec(&shared::activity::AgentActivityEvent {
            transcript_attempt: None,
            schema_version: shared::activity::AGENT_ACTIVITY_SCHEMA_VERSION,
            sequence: 1,
            session_id: session.into(),
            run_id: run.into(),
            parent_session_id: None,
            swarm: None,
            timestamp: chrono::Utc::now(),
            activity: serde_json::from_value(activity).expect("valid activity"),
            durable: false,
        })
        .expect("envelope serializes")
    }

    /// A child activity envelope: the orchestrator's child-scoped emitter
    /// stamps the child's own session/run ids plus the SwarmChildRef.
    fn child_activity_envelope(
        child_session: &str,
        child_run: &str,
        swarm_run: &str,
        wave_index: i64,
        child_index: usize,
        activity: serde_json::Value,
    ) -> Vec<u8> {
        serde_json::to_vec(&shared::activity::AgentActivityEvent {
            transcript_attempt: None,
            schema_version: shared::activity::AGENT_ACTIVITY_SCHEMA_VERSION,
            sequence: 7,
            session_id: child_session.into(),
            run_id: child_run.into(),
            parent_session_id: Some("parent".into()),
            swarm: Some(shared::activity::SwarmChildRef {
                swarm_run_id: swarm_run.into(),
                wave_index,
                child_index,
                worker_slot: child_index,
                profile_id: "grug".into(),
            }),
            timestamp: chrono::Utc::now(),
            activity: serde_json::from_value(activity).expect("valid activity"),
            durable: false,
        })
        .expect("envelope serializes")
    }

    #[test]
    fn swarm_event_for_run_forwards_parent_activity_envelopes() {
        // The streaming planner turn's reasoning delta, serialized as the
        // sink serializes it (full envelope under `oxloop.event`), must pass
        // the per-run filter so the desktop's live bubble receives it.
        let envelope = parent_activity_envelope(
            "sess-1",
            "run-1",
            serde_json::json!({"type": "reasoning_delta", "delta": "thinking", "accumulated": "thinking"}),
        );
        let message = crate::protocol::GatewayMessage::event(
            crate::protocol::events::OXLOOP_EVENT,
            serde_json::from_slice::<serde_json::Value>(&envelope).expect("json"),
        );
        // Forwarded, and not the terminal frame (only `swarm.completed` is).
        assert_eq!(
            swarm_event_for_run(&message, "sess-1", "run-1"),
            Some(false)
        );
    }

    #[test]
    fn swarm_event_for_run_rejects_foreign_session_or_run() {
        let envelope = parent_activity_envelope(
            "sess-1",
            "run-1",
            serde_json::json!({"type": "reasoning_delta", "delta": "thinking", "accumulated": "thinking"}),
        );
        let data = serde_json::from_slice::<serde_json::Value>(&envelope).expect("json");
        // Same session, different run → drop.
        let other_run = crate::protocol::GatewayMessage::event(
            crate::protocol::events::OXLOOP_EVENT,
            data.clone(),
        );
        assert_eq!(swarm_event_for_run(&other_run, "sess-1", "run-2"), None);
        // Different session, same run → drop.
        let other_session =
            crate::protocol::GatewayMessage::event(crate::protocol::events::OXLOOP_EVENT, data);
        assert_eq!(swarm_event_for_run(&other_session, "sess-2", "run-1"), None);
    }

    #[test]
    fn swarm_event_for_run_keeps_swarm_event_semantics() {
        // Progress for this run forwards; completed is the terminal frame;
        // progress for another run drops; unknown names drop.
        let progress = crate::protocol::GatewayMessage::event(
            crate::protocol::events::SWARM_PROGRESS,
            serde_json::json!({"session_id": "sess-1", "swarm_run_id": "run-1"}),
        );
        assert_eq!(
            swarm_event_for_run(&progress, "sess-1", "run-1"),
            Some(false)
        );

        let completed = crate::protocol::GatewayMessage::event(
            crate::protocol::events::SWARM_COMPLETED,
            serde_json::json!({"session_id": "sess-1", "swarm_run_id": "run-1"}),
        );
        assert_eq!(
            swarm_event_for_run(&completed, "sess-1", "run-1"),
            Some(true)
        );

        let other_run_progress = crate::protocol::GatewayMessage::event(
            crate::protocol::events::SWARM_PROGRESS,
            serde_json::json!({"session_id": "sess-1", "swarm_run_id": "run-2"}),
        );
        assert_eq!(
            swarm_event_for_run(&other_run_progress, "sess-1", "run-1"),
            None
        );

        let unrelated = crate::protocol::GatewayMessage::event(
            "other.event",
            serde_json::json!({"session_id": "sess-1", "run_id": "run-1"}),
        );
        assert_eq!(swarm_event_for_run(&unrelated, "sess-1", "run-1"), None);
    }

    #[test]
    fn swarm_wave_note_events_forward_to_session_and_run_streams() {
        // An operator note landing on a live wave (steer or direct board
        // post) reaches both live SSE surfaces as a non-terminal frame so
        // the board feed updates without a snapshot poll — and a note for
        // another session or run never crosses.
        let note = crate::protocol::GatewayMessage::event(
            crate::protocol::events::SWARM_WAVE_NOTE,
            serde_json::json!({
                "session_id": "sess-1",
                "swarm_run_id": "run-1",
                "wave": 2,
                "note": {"seq": 7, "author": "operator", "message": "hi", "at": "2026-01-01T00:00:00Z"}
            }),
        );
        assert_eq!(
            swarm_event_for_run(&note, "sess-1", "run-1"),
            Some(false),
            "the per-run stream carries the note and stays open"
        );
        assert_eq!(
            swarm_event_for_session(&note, "sess-1"),
            Some(false),
            "the per-session stream carries the note and stays open"
        );
        assert_eq!(swarm_event_for_run(&note, "sess-1", "run-2"), None);
        assert_eq!(swarm_event_for_session(&note, "sess-2"), None);
    }

    #[test]
    fn swarm_event_for_run_forwards_child_activity_envelopes() {
        // A child's envelopes carry the CHILD session/run ids, but the
        // SwarmChildRef stamps the swarm run id — the per-run stream must
        // forward them so the banner's child cards fold live timelines.
        let envelope = child_activity_envelope(
            "child-sess-1",
            "child-run-1",
            "swarm-run-1",
            1,
            2,
            serde_json::json!({
                "type": "tool_started",
                "tool_call_id": "tc-1",
                "tool_name": "read",
                "summary": "Reading README.md"
            }),
        );
        let message = crate::protocol::GatewayMessage::event(
            crate::protocol::events::OXLOOP_EVENT,
            serde_json::from_slice::<serde_json::Value>(&envelope).expect("json"),
        );
        assert_eq!(
            swarm_event_for_run(&message, "parent", "swarm-run-1"),
            Some(false)
        );
    }

    #[test]
    fn swarm_event_for_run_rejects_child_envelopes_of_other_runs() {
        let envelope = child_activity_envelope(
            "child-sess-1",
            "child-run-1",
            "swarm-run-OTHER",
            1,
            2,
            serde_json::json!({"type": "tool_started", "tool_call_id": "tc-1", "tool_name": "read", "summary": "x"}),
        );
        let message = crate::protocol::GatewayMessage::event(
            crate::protocol::events::OXLOOP_EVENT,
            serde_json::from_slice::<serde_json::Value>(&envelope).expect("json"),
        );
        assert_eq!(swarm_event_for_run(&message, "parent", "swarm-run-1"), None);
    }

    #[test]
    fn planner_roster_collapses_a_single_entry_roster() {
        // Roster honesty: one Small Brain profile means no bench to choose
        // from — the planner is told that plainly instead of getting a list.
        let roster = planner_roster(&[("qwen_next".to_string(), "qwen/qwen3.8-flash".to_string())]);
        assert_eq!(
            roster,
            "All workers run qwen_next using model qwen/qwen3.8-flash"
        );
    }

    #[test]
    fn planner_roster_lists_each_profile_for_multiple_entries() {
        let roster = planner_roster(&[
            ("alpha".to_string(), "m/a".to_string()),
            ("beta".to_string(), "m/b".to_string()),
        ]);
        assert_eq!(roster, "- alpha using model m/a\n- beta using model m/b");
    }

    #[test]
    fn breaker_keeps_relative_order_when_every_candidate_is_tripped() {
        // All-tripped must not fail the launch or scramble the ladder — the
        // original order stands (primary first), since demotion is moot.
        let breaker = shared::failover::FailoverBreaker::default();
        for name in ["primary", "alpha", "zeta"] {
            breaker.record_failure(name);
        }
        let ladder = vec![
            "primary".to_string(),
            "alpha".to_string(),
            "zeta".to_string(),
        ];
        let (ordered, demoted) = breaker.order(&ladder);
        assert_eq!(ordered, ladder);
        assert_eq!(demoted.len(), 3);
    }

    #[tokio::test]
    async fn probe_skips_a_dead_primary_and_short_circuits_at_the_first_live() {
        // Phase 3a: a dead primary is probed, skipped, and reported; the first
        // live candidate wins and the unprobed tail keeps its relative order —
        // the healthy fleet pays exactly one probe per dead candidate plus the
        // winner's.
        let ladder = vec![
            "dead-primary".to_string(),
            "live".to_string(),
            "unprobed".to_string(),
        ];
        let mut probed: Vec<String> = Vec::new();
        let (ordered, probed_dead) = probe_planner_candidates(ladder, |name| {
            let alive = name != "dead-primary";
            probed.push(name);
            async move { alive }
        })
        .await;
        assert_eq!(
            ordered,
            vec![
                "live".to_string(),
                "dead-primary".to_string(),
                "unprobed".to_string()
            ],
            "the live winner fronts the ladder"
        );
        assert_eq!(probed_dead, vec!["dead-primary".to_string()]);
        // Short-circuit: the probe stops at the first live candidate.
        assert_eq!(probed, vec!["dead-primary".to_string(), "live".to_string()]);
    }

    #[tokio::test]
    async fn probe_keeps_the_ladder_when_every_candidate_probes_dead() {
        // The probe may be wrong (or the whole fleet down) — it never cancels a
        // launch by itself. The operator's ladder stands and the real planning
        // turns surface the truth; every candidate is reported dead.
        let ladder = vec!["a".to_string(), "b".to_string()];
        let (ordered, probed_dead) =
            probe_planner_candidates(ladder.clone(), |_name| async { false }).await;
        assert_eq!(ordered, ladder);
        assert_eq!(probed_dead, ladder);
    }

    #[tokio::test]
    async fn probe_with_a_healthy_primary_is_a_no_op() {
        let ladder = vec!["primary".to_string(), "backup".to_string()];
        let (ordered, probed_dead) =
            probe_planner_candidates(ladder.clone(), |_name| async { true }).await;
        assert_eq!(ordered, ladder);
        assert!(probed_dead.is_empty());
    }
}
