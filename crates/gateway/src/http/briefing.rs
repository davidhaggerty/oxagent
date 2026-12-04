use super::TransportState;
use chrono::Utc;
#[cfg(test)]
use runtime::memory::Memory;
use runtime::memory::{ChecklistStatus, SessionGuidance, SessionWorkState, WorkerStatus};
use serde::Serialize;
use shared::text::{compact, tokenize};
use shared::types::Timestamp;
use std::collections::HashSet;

const MAX_BRIEF_GUIDANCE: usize = 3;
const MAX_BRIEF_ACTIONS: usize = 3;
const MAX_BRIEF_OUTCOMES: usize = 3;

#[derive(Debug, Clone, Serialize)]
pub struct SessionBriefing {
    pub session_id: String,
    pub headline: String,
    pub goal: Option<String>,
    pub rendered: String,
    pub token_estimate: usize,
    pub next_actions: Vec<String>,
    pub guidance: Vec<String>,
    pub recent_outcomes: Vec<String>,
    pub alerts: Vec<String>,
    pub updated_at: Timestamp,
}

fn select_guidance(guidance: &[SessionGuidance], query_terms: &[String]) -> Vec<String> {
    let query_set = query_terms.iter().cloned().collect::<HashSet<_>>();
    let mut ranked = guidance
        .iter()
        .map(|entry| {
            let haystack = format!("{} {} {}", entry.name, entry.guidance, entry.tags.join(" "));
            let score = tokenize(&haystack, 3)
                .into_iter()
                .filter(|token| query_set.contains(token))
                .count();
            (score, entry)
        })
        .collect::<Vec<_>>();

    ranked.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| left.1.name.cmp(&right.1.name))
    });

    ranked
        .into_iter()
        .filter(|(score, _)| *score > 0)
        .take(MAX_BRIEF_GUIDANCE)
        .map(|(_, entry)| format!("{}: {}", entry.name, compact(&entry.guidance, 96)))
        .collect()
}

fn build_session_briefing_for_work(
    work: SessionWorkState,
    session_id: String,
) -> Option<SessionBriefing> {
    let goal = work.goal.clone().or_else(|| {
        work.inbox
            .iter()
            .find(|item| item.status == runtime::memory::InboxStatus::Pending)
            .map(|item| item.message.clone())
    });

    let next_actions = work
        .checklist
        .iter()
        .filter(|item| {
            matches!(
                item.status,
                ChecklistStatus::Pending | ChecklistStatus::InProgress
            )
        })
        .take(MAX_BRIEF_ACTIONS)
        .map(|item| {
            if let Some(details) = &item.details {
                format!("{} ({})", item.title, compact(details, 72))
            } else {
                item.title.clone()
            }
        })
        .collect::<Vec<_>>();

    let recent_outcomes = work
        .checklist
        .iter()
        .rev()
        .filter(|item| {
            matches!(
                item.status,
                ChecklistStatus::Done | ChecklistStatus::Blocked
            )
        })
        .take(MAX_BRIEF_OUTCOMES)
        .map(|item| {
            let prefix = match item.status {
                ChecklistStatus::Done => "[done]",
                ChecklistStatus::Blocked => "[blocked]",
                _ => "[other]",
            };
            let outcome = item
                .outcome
                .as_deref()
                .map(|value| compact(value, 100))
                .unwrap_or_else(|| "no outcome recorded".to_string());
            format!("{} {}: {}", prefix, item.title, outcome)
        })
        .collect::<Vec<_>>();

    let mut query_terms = Vec::new();
    if let Some(goal) = &goal {
        query_terms.extend(tokenize(goal, 4));
    }
    for action in &next_actions {
        query_terms.extend(tokenize(action, 4));
    }
    for inbox_item in work
        .inbox
        .iter()
        .filter(|item| item.status == runtime::memory::InboxStatus::Pending)
    {
        query_terms.extend(tokenize(&inbox_item.message, 4));
    }
    query_terms.sort();
    query_terms.dedup();

    let guidance = if query_terms.is_empty() {
        work.guidance
            .iter()
            .take(MAX_BRIEF_GUIDANCE)
            .map(|entry| format!("{}: {}", entry.name, compact(&entry.guidance, 96)))
            .collect::<Vec<_>>()
    } else {
        select_guidance(&work.guidance, &query_terms)
    };

    let pending_inbox = work
        .inbox
        .iter()
        .filter(|item| item.status == runtime::memory::InboxStatus::Pending)
        .count();
    let mut alerts = Vec::new();
    if pending_inbox > 0 {
        alerts.push(format!("{} pending inbox update(s)", pending_inbox));
    }
    if work.worker.status == WorkerStatus::Blocked {
        alerts.push("worker is blocked until re-queued".to_string());
    }
    if let Some(error) = &work.worker.last_error {
        alerts.push(format!("last error: {}", compact(error, 90)));
    }

    let headline = goal
        .as_ref()
        .map(|goal| compact(goal, 72))
        .unwrap_or_else(|| "Session mission brief".to_string());
    let mut sections = vec![format!("Mission Brief: {}", headline)];

    if let Some(goal) = &goal {
        sections.push(format!("Goal: {}", compact(goal, 120)));
    }
    if !next_actions.is_empty() {
        sections.push(format!("Next:\n- {}", next_actions.join("\n- ")));
    }
    if !guidance.is_empty() {
        sections.push(format!("Guidance:\n- {}", guidance.join("\n- ")));
    }
    if !recent_outcomes.is_empty() {
        sections.push(format!("Recent:\n- {}", recent_outcomes.join("\n- ")));
    }
    if !alerts.is_empty() {
        sections.push(format!("Alerts:\n- {}", alerts.join("\n- ")));
    }

    let rendered = sections.join("\n\n");
    let token_estimate = rendered.chars().count().div_ceil(4);

    Some(SessionBriefing {
        session_id,
        headline,
        goal,
        rendered,
        token_estimate,
        next_actions,
        guidance,
        recent_outcomes,
        alerts,
        updated_at: Utc::now(),
    })
}

pub(in crate::http) async fn build_session_briefing_from_app(
    state: &TransportState,
    session_id: &str,
) -> Option<SessionBriefing> {
    let work = state
        .runtime
        .sessions()
        .work_state(&session_id.to_string())
        .await?;
    build_session_briefing_for_work(work, session_id.to_string())
}

/// Pre-run briefing: a session that has never run gets a
/// placeholder mission brief embedding the live workspace-context preview —
/// the same brief sections (root, manifests, attributed instruction files)
/// and git line the agent's first run would inject, built by the same
/// agent-crate code so the preview cannot drift.
pub(crate) fn prerun_session_briefing(
    session_id: &str,
    workspace_context: Option<&runtime::WorkspaceContextPreview>,
) -> SessionBriefing {
    let mut sections = vec![
        "Mission Brief: No work yet".to_string(),
        "This session hasn't run yet — no goal, checklist, or guidance recorded.".to_string(),
    ];
    match workspace_context {
        Some(preview) => {
            let mut pickup = match &preview.rendered {
                Some(rendered) => rendered.clone(),
                None => format!(
                    "Workspace Brief\nRoot: {}\n(no instruction files or manifests yet)",
                    preview.root
                ),
            };
            if let Some(git_state) = &preview.git_state {
                pickup.push_str("\n\n");
                pickup.push_str(git_state);
            }
            sections.push("Workspace context the agent will pick up on its first run:".to_string());
            sections.push(pickup);
        }
        None => sections.push(
            "No workspace is attached to this session yet — attach one to preview \
             AGENTS.md pickup."
                .to_string(),
        ),
    }
    let rendered = sections.join("\n\n");
    let token_estimate = rendered.chars().count().div_ceil(4);
    SessionBriefing {
        session_id: session_id.to_string(),
        headline: "No work yet".to_string(),
        goal: None,
        rendered,
        token_estimate,
        next_actions: Vec::new(),
        guidance: Vec::new(),
        recent_outcomes: Vec::new(),
        alerts: Vec::new(),
        updated_at: Utc::now(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime::memory::{ChecklistItem, SessionGuidance};

    #[tokio::test]
    async fn test_build_session_briefing_compiles_compact_view() {
        let dir = tempfile::tempdir().unwrap();
        let memory = Memory::load_persistent(dir.path().join("memory.db"))
            .await
            .unwrap();
        let session_id = "brief-test".to_string();
        memory
            .update_work_state(&session_id, |work| {
                work.goal = Some("Stabilize the payment pipeline".to_string());
                work.guidance.push(SessionGuidance::new(
                    "Incident triage",
                    "Check recent changes and logs before editing code.",
                    vec!["ops".to_string()],
                ));
                work.checklist.push(ChecklistItem::pending(
                    "Inspect payment logs",
                    Some("Find the first timeout"),
                ));
            })
            .await
            .unwrap();

        // Fetch the persisted work state the same way the production wrapper
        // (`build_session_briefing_from_app`) does, then run the shared
        // builder on it.
        let work = memory.get_work_state(&session_id).await.unwrap();
        let briefing = build_session_briefing_for_work(work, session_id)
            .expect("work state exists, so a briefing is built");
        assert!(briefing.rendered.contains("Mission Brief"));
        assert!(briefing.rendered.contains("Stabilize the payment pipeline"));
        assert!(briefing.rendered.contains("Incident triage"));
        assert!(briefing.token_estimate > 0);
    }
}
