//! Shared Auto-routing turn machinery — the single decision + pin path
//! behind every surface that routes a message through the Brain Router: the
//! gateway's Auto launch endpoint (`POST /sessions/:id/router`) and the
//! armed one-shot sends (`/auto-pick-model-for-turn` → `oxagent.route_next`)
//! consumed by the gateway's REST/SSE send paths and the CLI's agent paths.
//!
//! Pick-and-pin semantics: a routing decision pins its winner to the
//! session's `oxagent.agent` — the same key `/model` and
//! `PATCH /sessions/:id/agent` write — so later turns run on the pinned
//! model directly. No router call, and the provider prefix cache stays
//! stable until a re-route picks a different model (which resets it).

use crate::facade::OxAgentRuntime;

/// A resolved + pinned routing decision.
#[derive(Debug, Clone)]
pub struct RoutedTurn {
    pub decision: shared::brain_router::RouterDecision,
    /// The session's pinned agent before this decision replaced it (`None`
    /// when the session had no pin). Surfaces the cache-reset fact: a
    /// previous pin that differs from the chosen agent means the prefix
    /// cache restarts on the new model.
    pub previous_agent: Option<String>,
}

/// Why a routing decision could not be resolved. The variants carry the
/// classification only — [`RouteDecisionError::message`] renders the same
/// operator-facing text on every surface.
#[derive(Debug)]
pub enum RouteDecisionError {
    /// No router engine is wired (`[features] brain_router` or
    /// `[brain_router] enabled` is off).
    Disabled,
    /// The cohort has no candidates configured.
    NoCandidates,
    /// The explicit agent override is not in the cohort.
    UnknownOverrideAgent(String),
    /// The engine failed to classify.
    Engine(String),
}

impl RouteDecisionError {
    pub fn message(&self) -> String {
        match self {
            Self::Disabled => {
                "Auto routing is disabled. Enable it in Auto settings or pick a manual agent."
                    .to_string()
            }
            Self::NoCandidates => {
                "No cohort candidates configured. Add brains to the cohort in Auto settings."
                    .to_string()
            }
            Self::UnknownOverrideAgent(agent) => {
                format!("Agent '{agent}' is not in the Auto cohort")
            }
            Self::Engine(error) => error.to_string(),
        }
    }
}

/// The candidate roster every routing surface routes over: the configured
/// `[multi_agent.agents]`, narrowed by an active `[brain_router.cohort.members]`
/// filter, sorted by profile id. Single source for the facade's probe roster
/// and the gateway's launch endpoint.
///
/// An archived profile is not a candidate: Auto picks what it may run, and a
/// model the operator retired must never be chosen for new work. An explicit
/// pin still resolves — archiving hides a profile from *offers*, it does not
/// revoke it.
pub(crate) fn cohort_candidates(
    config: &config::Config,
) -> Vec<shared::brain_router::BrainCandidate> {
    let cohort = &config.brain_router.cohort;
    let cohort_active = !cohort.members.is_empty();
    let mut candidates = config
        .multi_agent
        .agents
        .iter()
        .filter(|(name, agent)| {
            !agent.archived && (!cohort_active || cohort.members.contains_key(*name))
        })
        .map(|(name, agent)| {
            let member = cohort.members.get(name);
            shared::brain_router::BrainCandidate {
                name: name.clone(),
                role: match agent.role {
                    llm_providers::AgentRole::Small => shared::brain_router::BrainRole::Small,
                    llm_providers::AgentRole::Big => shared::brain_router::BrainRole::Big,
                },
                provider_type: match agent.provider.provider_type.unwrap_or_else(|| {
                    llm_providers::ProviderType::from_url(&agent.provider.base_url)
                }) {
                    llm_providers::ProviderType::Local => {
                        shared::brain_router::BrainProviderType::Local
                    }
                    llm_providers::ProviderType::Cloud => {
                        shared::brain_router::BrainProviderType::Cloud
                    }
                    llm_providers::ProviderType::Hybrid => {
                        shared::brain_router::BrainProviderType::Hybrid
                    }
                },
                model: agent.provider.model.clone(),
                priority: member.map(|m| m.priority).unwrap_or(0),
                execution_only: member.map(|m| m.execution_only).unwrap_or(false),
            }
        })
        .collect::<Vec<_>>();
    candidates.sort_by(|a, b| a.name.cmp(&b.name));
    candidates
}

/// Resolve the routing decision for `message`: an explicit non-empty
/// `agent_override` skips the engine (manual pin, strategy `manual`);
/// otherwise the generation's engine classifies with recent-history and
/// prior-outcome context signals (both best-effort — a read failure
/// degrades to message-only classification).
pub async fn resolve_router_decision(
    runtime: &OxAgentRuntime,
    session_id: &str,
    message: &str,
    agent_override: Option<&str>,
) -> std::result::Result<shared::brain_router::RouterDecision, RouteDecisionError> {
    let generation = runtime.generation();
    let candidates = cohort_candidates(&generation.config);
    if candidates.is_empty() {
        return Err(RouteDecisionError::NoCandidates);
    }
    if let Some(agent) = agent_override
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return match candidates.iter().find(|candidate| candidate.name == agent) {
            Some(chosen) => Ok(shared::brain_router::RouterDecision {
                chosen_agent: chosen.name.clone(),
                chosen_role: chosen.role,
                strategy: "manual",
                confidence: 1.0,
                rationale: "manual override".to_string(),
                router_tokens: None,
                router_latency_ms: 0,
            }),
            None => Err(RouteDecisionError::UnknownOverrideAgent(agent.to_string())),
        };
    }
    let Some(engine) = generation.router.clone() else {
        return Err(RouteDecisionError::Disabled);
    };
    let history = runtime
        .sessions()
        .history_window(&session_id.to_string(), 12)
        .await;
    let session_context = brain_router::build_session_excerpt(&history);
    let prior_outcome = runtime
        .durable_runs()
        .router_runs_for_session(session_id, 1)
        .await
        .ok()
        .and_then(|rows| rows.into_iter().next())
        .and_then(|row| {
            // Map the prior run's terminal state into the feedback enum.
            // Only surface a non-completed prior — a completed run is no
            // signal (don't bias on success). Unknown statuses are treated
            // as failed (matches ConsultStatus::from_trajectory_status).
            let completed = row.status == "completed";
            if completed {
                return None;
            }
            let role = row
                .chosen_role
                .as_deref()
                .map(shared::brain_router::BrainRole::from)
                .unwrap_or(shared::brain_router::BrainRole::Big);
            let status = if row.status == "cancelled" {
                shared::brain_router::PriorRouterStatus::Cancelled
            } else {
                shared::brain_router::PriorRouterStatus::Failed
            };
            Some(shared::brain_router::PriorRouterOutcome {
                chosen_role: role,
                status,
            })
        });
    let request = shared::brain_router::RouterRequest {
        message: message.to_string(),
        has_attachments: false,
        available_brains: candidates,
        session_context,
        prior_outcome,
    };
    engine
        .route(&request)
        .await
        .map_err(|error| RouteDecisionError::Engine(error.to_string()))
}

/// Pin the decision's winner as the session's selected agent — the same
/// metadata write `/model` performs. Returns the previous pin, if any.
pub async fn pin_router_decision(
    runtime: &OxAgentRuntime,
    session_id: &str,
    decision: &shared::brain_router::RouterDecision,
) -> shared::error::Result<Option<String>> {
    let sessions = runtime.sessions();
    let meta = sessions.metadata(&session_id.to_string()).await;
    let previous = meta
        .as_ref()
        .and_then(|meta| crate::agent::selected_agent(Some(meta)));
    sessions
        .update_metadata(&session_id.to_string(), |meta| {
            crate::agent::apply_selected_agent(meta, Some(&decision.chosen_agent));
        })
        .await?;
    Ok(previous)
}

/// Consume the one-shot Auto-routing arm (`oxagent.route_next`, set by
/// `/auto-pick-model-for-turn`): when armed, clear the flag, resolve the
/// decision for `message`, and pin the winner. `Ok(None)` means "not
/// armed — send normally". The arm is consumed before resolution, so a
/// failed resolution never silently re-routes a later message; the caller
/// surfaces the error and the next send runs normally.
pub async fn take_routed_turn(
    runtime: &OxAgentRuntime,
    session_id: &str,
    message: &str,
    agent_override: Option<&str>,
) -> shared::error::Result<Option<RoutedTurn>> {
    let sessions = runtime.sessions();
    let meta = sessions.metadata(&session_id.to_string()).await;
    let armed = meta
        .as_ref()
        .map(shared::types::route_next_armed)
        .unwrap_or(false);
    if !armed {
        return Ok(None);
    }
    sessions
        .update_metadata(&session_id.to_string(), |meta| {
            shared::types::apply_route_next(meta, false);
        })
        .await?;
    let decision = resolve_router_decision(runtime, session_id, message, agent_override)
        .await
        .map_err(|error| shared::Error::Gateway(error.message()))?;
    let previous_agent = pin_router_decision(runtime, session_id, &decision).await?;
    Ok(Some(RoutedTurn {
        decision,
        previous_agent,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facade::RuntimeBuilder;
    use std::sync::Arc;

    async fn router_test_runtime() -> (OxAgentRuntime, tempfile::TempDir) {
        let workspace = tempfile::tempdir().unwrap();
        let mut config = config::Config::default();
        config.agent.workspace = workspace.path().to_path_buf();
        config.agent.memory_path = std::path::PathBuf::from("memory.db");
        // Deterministic engine so route() needs no LLM call. Auto routing is
        // opt-in by default, and these tests exercise the routed path, so the
        // fixture enables it explicitly.
        config.brain_router.enabled = true;
        config.brain_router.engine = config::BrainRouterEngine::Deterministic;
        let store = Arc::new(memory::Store::from(
            memory::Memory::load_persistent(workspace.path().join("memory.db"))
                .await
                .unwrap(),
        ));
        let runtime = RuntimeBuilder::from_config_and_store(config, store)
            .build()
            .await
            .unwrap();
        (runtime, workspace)
    }

    #[tokio::test]
    async fn resolve_and_pin_round_trip() {
        let (runtime, _workspace) = router_test_runtime().await;
        let session_id = "router-pin-session".to_string();
        runtime
            .sessions()
            .create(&session_id, None, "test")
            .await
            .unwrap();

        // Manual override resolves without touching the engine.
        let decision = resolve_router_decision(&runtime, &session_id, "fix it", Some("local"))
            .await
            .unwrap();
        assert_eq!(decision.chosen_agent, "local");
        assert_eq!(decision.strategy, "manual");
        assert_eq!(decision.confidence, 1.0);

        // Pin writes oxagent.agent and reports no previous pin.
        let previous = pin_router_decision(&runtime, &session_id, &decision)
            .await
            .unwrap();
        assert_eq!(previous, None);
        let meta = runtime.sessions().metadata(&session_id).await;
        assert_eq!(
            crate::agent::selected_agent(meta.as_ref()).as_deref(),
            Some("local")
        );

        // Re-pinning reports the pin it replaced.
        let previous = pin_router_decision(&runtime, &session_id, &decision)
            .await
            .unwrap();
        assert_eq!(previous.as_deref(), Some("local"));

        // Unknown overrides fail loud with the operator-facing message.
        let error = resolve_router_decision(&runtime, &session_id, "fix it", Some("ghost"))
            .await
            .unwrap_err();
        assert!(
            error.message().contains("not in the Auto cohort"),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn deterministic_engine_resolves_without_an_llm_call() {
        let (runtime, _workspace) = router_test_runtime().await;
        let session_id = "router-engine-session".to_string();
        runtime
            .sessions()
            .create(&session_id, None, "test")
            .await
            .unwrap();
        let decision = resolve_router_decision(&runtime, &session_id, "hello", None)
            .await
            .unwrap();
        assert!(!decision.chosen_agent.is_empty());
        assert_ne!(decision.strategy, "manual");
    }

    #[tokio::test]
    async fn take_routed_turn_consumes_the_arm() {
        let (runtime, _workspace) = router_test_runtime().await;
        let session_id = "router-arm-session".to_string();
        runtime
            .sessions()
            .create(&session_id, None, "test")
            .await
            .unwrap();

        // Not armed → a normal send.
        assert!(take_routed_turn(&runtime, &session_id, "hi", None)
            .await
            .unwrap()
            .is_none());

        // Arm, take: decision + pin, arm cleared.
        runtime
            .sessions()
            .update_metadata(&session_id, |meta| {
                shared::types::apply_route_next(meta, true);
            })
            .await
            .unwrap();
        let turn = take_routed_turn(&runtime, &session_id, "hi", None)
            .await
            .unwrap()
            .expect("armed send must route");
        let meta = runtime.sessions().metadata(&session_id).await;
        assert_eq!(
            crate::agent::selected_agent(meta.as_ref()).as_deref(),
            Some(turn.decision.chosen_agent.as_str()),
            "the winner must be pinned"
        );
        assert!(
            !meta
                .as_ref()
                .map(shared::types::route_next_armed)
                .unwrap_or(false),
            "the arm must be consumed exactly once"
        );

        // A second send without re-arming is normal again.
        assert!(take_routed_turn(&runtime, &session_id, "again", None)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn failed_resolution_still_consumes_the_arm() {
        let (runtime, _workspace) = router_test_runtime().await;
        let session_id = "router-arm-fail-session".to_string();
        runtime
            .sessions()
            .create(&session_id, None, "test")
            .await
            .unwrap();
        runtime
            .sessions()
            .update_metadata(&session_id, |meta| {
                shared::types::apply_route_next(meta, true);
            })
            .await
            .unwrap();
        // Unknown override → error, and the arm is spent (a later send runs
        // normally instead of surprising the operator with a re-route).
        assert!(take_routed_turn(&runtime, &session_id, "hi", Some("ghost"))
            .await
            .is_err());
        let meta = runtime.sessions().metadata(&session_id).await;
        assert!(
            !meta
                .as_ref()
                .map(shared::types::route_next_armed)
                .unwrap_or(false),
            "the arm must be consumed even when resolution fails"
        );
    }
}
