//! Consult read-projection — the operator-facing list of the consults a
//! session has had. The single source for the gateway's
//! `GET /api/v1/sessions/:id/consults`, the CLI's `oxagent sessions consults`,
//! and the `/consult` slash read, so the three surfaces can never drift.
//!
//! A consult persists as an ordinary agent run on a child session
//! (`channel = "consult"`, parent linked via `sessions.parent_session_id`).
//! While a consult is still running, its live supervisor entry (kind
//! [`RunKind::Consult`], keyed by the same child session id) overlays the
//! persisted status — the same overlay pattern the swarm
//! `get_swarm_run` endpoint uses. Pure read: no LLM call, no persistence.

use shared::consult::{ConsultBudget, ConsultRunSummary};
use shared::error::Result;
use shared::supervisor::{RunKind, RunSupervisor};

use crate::OxAgentRuntime;

/// Page cap for the projection. Consult counts per session are small; the cap
/// is a bound, not a feature.
pub const CONSULT_PROJECTION_LIMIT: usize = 50;

/// The projection response: the session's consult history plus the LIVE
/// per-turn reach-up budget, when the session has an active capped turn.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SessionConsults {
    pub consults: Vec<ConsultRunSummary>,
    /// The broker's live per-turn ledger for the active Small-Brain turn —
    /// the operator-facing sibling of the budget footer the model sees.
    /// `None` (serialized out) when uncapped, no active turn, or not yet
    /// charged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_budget: Option<ConsultBudget>,
}

/// List the consults of `session_id` (the Small Brain's session), newest
/// first: persisted rows with the live supervisor status overlaid where the
/// consult child is still active — plus the live per-turn budget.
pub async fn list_session_consults(
    runtime: &OxAgentRuntime,
    session_id: &str,
) -> Result<SessionConsults> {
    let rows = runtime
        .store()
        .list_consult_runs(&session_id.to_string(), CONSULT_PROJECTION_LIMIT)
        .await?;
    let active = runtime.runs().active_runs().await.unwrap_or_default();
    let consults =
        rows.into_iter()
            .map(|row| {
                // A live consult entry carries the same child session id the
                // persisted row does — match on it so a running/timed_out consult
                // shows its real-time status instead of the stale persisted one.
                let live_status = active
                    .iter()
                    .find(|run| {
                        run.ticket.kind == RunKind::Consult
                            && run.ticket.session_id.as_deref() == Some(row.session_id.as_str())
                    })
                    .map(|run| run.status.as_str());
                ConsultRunSummary {
                    run_id: row.run_id,
                    session_id: row.session_id,
                    status: live_status
                        .map(str::to_string)
                        .unwrap_or_else(|| row.status.clone()),
                    started_at: row.started_at,
                    finished_at: row.finished_at,
                    model: row.model,
                    selected_agent: row.selected_agent,
                    prompt_tokens: row.prompt_tokens,
                    completion_tokens: row.completion_tokens,
                    total_tokens: row.total_tokens,
                    // Cache hit-rate on the Big Brain's own run (schema v41
                    // columns): verifies on real traffic that the consult child's
                    // shared scaffold actually hits the provider's disk cache —
                    // the same accounting `runtime::session_stats` reports for
                    // session totals.
                    cached_input_tokens: row.cached_input_tokens as usize,
                    cache_write_tokens: row.cache_write_tokens as usize,
                    cache_miss_tokens: row.cache_miss_tokens as usize,
                    cache_breakdown_calls: row.cache_breakdown_calls as usize,
                    // Coverage-gated: `Some` only when at least one LLM call
                    // reported a breakdown — a provider that honestly reports
                    // zero cached tokens renders as a measured 0%, while zero
                    // coverage stays `None` (an unreported breakdown must not
                    // read as a measured miss).
                    cache_hit_rate_bps: (row.prompt_tokens > 0 && row.cache_breakdown_calls > 0)
                        .then(|| {
                            ((row.cached_input_tokens as f64 / row.prompt_tokens as f64) * 10_000.0)
                                .round()
                                .min(10_000.0) as u32
                        }),
                    error: row.error,
                    final_response: row.final_response,
                }
            })
            .collect();
    let turn_budget = active_turn_budget(runtime, session_id, &active).await;
    Ok(SessionConsults {
        consults,
        turn_budget,
    })
}

/// Resolve the live per-turn budget for the session's active turn. The
/// broker's ledger is keyed by the Small-Brain run id the `consult` tool
/// carries (`ctx.run_id`). Direct path: the session's active top-level run id.
/// Fallback (robust when the ids differ): the parent run id of an active
/// consult child whose session links back to this session.
async fn active_turn_budget(
    runtime: &OxAgentRuntime,
    session_id: &str,
    active: &[shared::supervisor::RunSnapshot],
) -> Option<ConsultBudget> {
    let generation = runtime.generation();
    let broker = generation.consult.as_ref()?;
    let top = active.iter().find(|run| {
        run.status.is_active()
            && matches!(
                run.ticket.kind,
                RunKind::Chat | RunKind::Auto | RunKind::Swarm
            )
            && run.ticket.session_id.as_deref() == Some(session_id)
    });
    if let Some(run) = top {
        if let Some(budget) = broker.turn_budget(&run.ticket.run_id) {
            return Some(budget);
        }
    }
    for run in active
        .iter()
        .filter(|run| run.ticket.kind == RunKind::Consult && run.status.is_active())
    {
        let Some(child_session) = run.ticket.session_id.as_deref() else {
            continue;
        };
        let linked = runtime
            .store()
            .get_session_metadata(&child_session.to_string())
            .await
            .and_then(|meta| meta.parent_session_id)
            .as_deref()
            == Some(session_id);
        if linked {
            if let Some(parent) = run.ticket.parent_run_id.as_deref() {
                if let Some(budget) = broker.turn_budget(parent) {
                    return Some(budget);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use memory::AgentRunRecord;
    use shared::supervisor::{RunKind, RunStatus, RunSupervisor, RunTicket};
    use shared::types::SessionMetadata;

    use crate::test_support::test_runtime;

    fn consult_run(child: &str, status: &str, answer: &str) -> AgentRunRecord {
        let now = chrono::Utc::now();
        AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            prompt_section_sizes: Vec::new(),
            tool_surface_bytes: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: format!("run-{child}"),
            session_id: child.to_string(),
            channel: "consult".to_string(),
            user_id: None,
            model: "big-brain".to_string(),
            thread_id: child.to_string(),
            route_mode: None,
            requested_agent: Some("big-brain".to_string()),
            selected_agent: Some("big-brain".to_string()),
            status: status.to_string(),
            started_at: now,
            finished_at: (status != "running").then_some(now),
            final_response: Some(answer.to_string()),
            final_reasoning: None,
            error: None,
            total_tool_calls: 0,
            steps: Vec::new(),
            events: Vec::new(),
            command_approvals: Vec::new(),
            prompt_tokens: 10,
            completion_tokens: 20,
            total_tokens: 30,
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
        }
    }

    async fn seed_parent_and_child(store: &memory::Store, parent: &str, child: &str) {
        store
            .create_session(parent.to_string(), SessionMetadata::new())
            .await
            .unwrap();
        let mut meta = SessionMetadata::new();
        meta.channel = Some("consult".to_string());
        meta.parent_session_id = Some(parent.to_string());
        store.create_session(child.to_string(), meta).await.unwrap();
    }

    /// The projection returns the Big Brain's answer, profile, and cost for
    /// the parent session's consult children.
    #[tokio::test]
    async fn projection_lists_consult_children_with_answer() {
        let (runtime, store) = test_runtime().await;
        seed_parent_and_child(&store, "parent-session", "consult-child").await;
        store
            .record_agent_run(consult_run(
                "consult-child",
                "completed",
                "use jittered backoff",
            ))
            .await
            .unwrap();

        let consults = list_session_consults(&runtime, "parent-session")
            .await
            .unwrap()
            .consults;
        assert_eq!(consults.len(), 1);
        let consult = &consults[0];
        assert_eq!(consult.session_id, "consult-child");
        assert_eq!(consult.status, "completed");
        assert_eq!(consult.selected_agent.as_deref(), Some("big-brain"));
        assert_eq!(consult.total_tokens, 30);
        assert_eq!(
            consult.final_response.as_deref(),
            Some("use jittered backoff")
        );
        // No provider breakdown reported → no derived hit rate.
        assert_eq!(consult.cache_hit_rate_bps, None);
    }

    /// The projection derives the consult's cache hit rate from the
    /// provider-reported breakdown (schema v41 columns), so the operator can
    /// verify the child's shared scaffold is served at the cached rate.
    #[tokio::test]
    async fn projection_derives_cache_hit_rate_from_reported_tokens() {
        let (runtime, store) = test_runtime().await;
        seed_parent_and_child(&store, "parent-session", "consult-child").await;
        let mut run = consult_run("consult-child", "completed", "cached answer");
        run.prompt_tokens = 10_000;
        run.completion_tokens = 2_000;
        run.total_tokens = 12_000;
        run.cached_input_tokens = 8_000;
        run.cache_write_tokens = 500;
        run.cache_miss_tokens = 1_500;
        run.cache_breakdown_calls = 1;
        store.record_agent_run(run).await.unwrap();

        let consults = list_session_consults(&runtime, "parent-session")
            .await
            .unwrap()
            .consults;
        let consult = &consults[0];
        assert_eq!(consult.cached_input_tokens, 8_000);
        assert_eq!(consult.cache_write_tokens, 500);
        assert_eq!(consult.cache_miss_tokens, 1_500);
        assert_eq!(consult.cache_breakdown_calls, 1);
        assert_eq!(consult.cache_hit_rate_bps, Some(8_000));
    }

    /// A consult whose provider reports no breakdown stays at zero coverage —
    /// the rate renders "n/a" (None), never a measured 0%.
    #[tokio::test]
    async fn projection_leaves_unreported_breakdowns_at_none() {
        let (runtime, store) = test_runtime().await;
        seed_parent_and_child(&store, "parent-session", "consult-child").await;
        let mut run = consult_run("consult-child", "completed", "plain answer");
        run.prompt_tokens = 10_000;
        run.completion_tokens = 2_000;
        run.total_tokens = 12_000;
        store.record_agent_run(run).await.unwrap();

        let consults = list_session_consults(&runtime, "parent-session")
            .await
            .unwrap()
            .consults;
        assert_eq!(consults[0].cache_breakdown_calls, 0);
        assert_eq!(consults[0].cache_hit_rate_bps, None);
    }

    /// While a consult child is live, the supervisor entry overlays the
    /// persisted status — a paused consult shows `paused`, not the stale
    /// persisted `running`. (Terminal entries are gone from the registry, so
    /// the overlay only ever upgrades an active run's status.)
    #[tokio::test]
    async fn projection_overlays_live_supervisor_status() {
        let (runtime, store) = test_runtime().await;
        seed_parent_and_child(&store, "parent-session", "consult-child").await;
        store
            .record_agent_run(consult_run("consult-child", "running", "pending"))
            .await
            .unwrap();

        // A live consult entry for the same child session, paused by the
        // operator mid-answer.
        let ticket = RunTicket {
            run_id: "live-consult-1".to_string(),
            session_id: Some("consult-child".to_string()),
            kind: RunKind::Consult,
            parent_run_id: None,
            generation_id: 1,
            created_at: chrono::Utc::now(),
        };
        runtime.runs().register(ticket).await.unwrap();
        runtime
            .runs()
            .transition("live-consult-1", RunStatus::Running)
            .await
            .unwrap();
        runtime.runs().pause("live-consult-1").await.unwrap();

        let consults = list_session_consults(&runtime, "parent-session")
            .await
            .unwrap()
            .consults;
        assert_eq!(consults.len(), 1);
        assert_eq!(consults[0].status, "paused", "live status overlays");
    }

    /// Sessions that never consulted project an empty list, not an error.
    #[tokio::test]
    async fn projection_is_empty_for_sessions_without_consults() {
        let (runtime, store) = test_runtime().await;
        store
            .create_session("quiet-session".to_string(), SessionMetadata::new())
            .await
            .unwrap();
        let consults = list_session_consults(&runtime, "quiet-session")
            .await
            .unwrap()
            .consults;
        assert!(consults.is_empty());
    }
}
