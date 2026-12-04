//! Runtime-owned scheduled and checklist session work.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use llm_providers::ChatMessage;
use memory::{
    ChecklistItem, ChecklistStatus, InboxItem, InboxStatus, ScheduledTaskDelivery,
    SessionWorkState, WorkerStatus,
};
use shared::error::{Error, Result};
use shared::supervisor::{RunKind, RunStatus, RunSupervisor, RunTicket};
use tokio_util::sync::CancellationToken;

use crate::OxAgentRuntime;

const MAX_PLANNER_ITEMS: usize = 8;
const SCHEDULE_SOURCE: &str = "runtime_schedule";
const ITEM_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Outcome recorded on a checklist item the operator stopped mid-run. Kept
/// distinct from an error so the worker's `last_error` never reports a
/// deliberate stop as one.
const CANCELLED_OUTCOME: &str = "cancelled by operator";

#[derive(Clone)]
pub(crate) struct RuntimeWorkDriver {
    runtime: OxAgentRuntime,
}

impl std::fmt::Debug for RuntimeWorkDriver {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RuntimeWorkDriver")
            .finish_non_exhaustive()
    }
}

#[async_trait::async_trait]
impl super::WorkDriver for RuntimeWorkDriver {
    async fn tick(&self) -> Result<()> {
        self.runtime.work_tick().await
    }

    async fn next_delay(&self) -> Result<Duration> {
        self.runtime.next_work_delay().await
    }
}

pub(crate) fn driver(runtime: OxAgentRuntime) -> Arc<dyn super::WorkDriver> {
    Arc::new(RuntimeWorkDriver { runtime })
}

fn normalize(value: &str) -> String {
    value
        .trim()
        .to_lowercase()
        .chars()
        .filter(|character| character.is_alphanumeric() || character.is_whitespace())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn brief(work: &SessionWorkState) -> String {
    let goal = work
        .goal
        .clone()
        .or_else(|| {
            work.inbox
                .iter()
                .find(|item| item.status == InboxStatus::Pending)
                .map(|item| item.message.clone())
        })
        .unwrap_or_else(|| "No goal set".to_string());
    let next = work
        .checklist
        .iter()
        .filter(|item| {
            matches!(
                item.status,
                ChecklistStatus::Pending | ChecklistStatus::InProgress
            )
        })
        .take(3)
        .map(|item| format!("- {}", item.title))
        .collect::<Vec<_>>()
        .join("\n");
    let recent = work
        .checklist
        .iter()
        .rev()
        .filter(|item| {
            matches!(
                item.status,
                ChecklistStatus::Done | ChecklistStatus::Blocked
            )
        })
        .take(3)
        .map(|item| {
            format!(
                "- {}: {}",
                item.title,
                item.outcome.clone().unwrap_or_default()
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let guidance = work
        .guidance
        .iter()
        .map(|item| format!("- {}: {}", item.name, item.guidance))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "Mission Brief\nGoal: {goal}\nNext:\n{}\nRecent:\n{}\nGuidance:\n{}",
        if next.is_empty() { "(none)" } else { &next },
        if recent.is_empty() { "(none)" } else { &recent },
        if guidance.is_empty() {
            "(none)"
        } else {
            &guidance
        },
    )
}

fn extract_json(raw: &str) -> Option<&str> {
    let raw = raw.trim();
    let raw = raw.strip_prefix("```json").unwrap_or(raw).trim();
    let raw = raw.strip_prefix("```").unwrap_or(raw).trim();
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    Some(&raw[start..=end])
}

#[derive(serde::Deserialize)]
struct PlannerResponse {
    checklist: Vec<PlannerItem>,
}

#[derive(serde::Deserialize)]
struct PlannerItem {
    title: String,
    details: Option<String>,
}

fn merge_checklists(
    existing: &SessionWorkState,
    planned: Vec<ChecklistItem>,
) -> Vec<ChecklistItem> {
    let mut merged = existing
        .checklist
        .iter()
        .filter(|item| {
            matches!(
                item.status,
                ChecklistStatus::Done | ChecklistStatus::Blocked
            )
        })
        .cloned()
        .collect::<Vec<_>>();
    for mut item in planned {
        if merged
            .iter()
            .any(|existing| normalize(&existing.title) == normalize(&item.title))
        {
            continue;
        }
        item.status = ChecklistStatus::Pending;
        merged.push(item);
    }
    merged
}

async fn plan(
    runtime: &OxAgentRuntime,
    goal: &str,
    existing: &SessionWorkState,
) -> Result<Vec<ChecklistItem>> {
    let pending = existing
        .checklist
        .iter()
        .filter(|item| {
            matches!(
                item.status,
                ChecklistStatus::Pending | ChecklistStatus::InProgress
            )
        })
        .map(|item| format!("- {}", item.title))
        .collect::<Vec<_>>()
        .join("\n");
    let inbox = existing
        .inbox
        .iter()
        .filter(|item| item.status == InboxStatus::Pending)
        .map(|item| format!("- {}", item.message))
        .collect::<Vec<_>>()
        .join("\n");
    let messages = vec![
        ChatMessage::text(
            "system",
            include_str!("../../../prompts/session-work-planner-system.md"),
        ),
        ChatMessage::text(
            "user",
            include_str!("../../../prompts/session-work-planner-user.md")
                .replace("{goal}", goal)
                .replace(
                    "{pending}",
                    if pending.is_empty() {
                        "(none)"
                    } else {
                        &pending
                    },
                )
                .replace("{inbox}", if inbox.is_empty() { "(none)" } else { &inbox })
                .replace("{brief}", &brief(existing))
                .replace("{max_items}", &MAX_PLANNER_ITEMS.to_string()),
        ),
    ];
    let response = runtime
        .generation()
        .agents
        .planner_chat(&messages, None)
        .await
        .map_err(|error| Error::Gateway(error.to_string()))?
        .1;
    let json = extract_json(&response.content)
        .ok_or_else(|| Error::Gateway("Planner did not return JSON".to_string()))?;
    let parsed: PlannerResponse = serde_json::from_str(json)
        .map_err(|error| Error::Gateway(format!("Planner returned invalid JSON: {error}")))?;
    let planned = parsed
        .checklist
        .into_iter()
        .take(MAX_PLANNER_ITEMS)
        .map(|item| ChecklistItem::pending(item.title, item.details))
        .collect::<Vec<_>>();
    if planned.is_empty() {
        return Err(Error::Gateway(
            "Planner returned an empty checklist".to_string(),
        ));
    }
    Ok(merge_checklists(existing, planned))
}

pub(crate) async fn refresh(
    runtime: &OxAgentRuntime,
    session_id: &str,
    auto_run_override: Option<bool>,
) -> Result<SessionWorkState> {
    let store = runtime.store();
    let session_id = session_id.to_string();
    store.ensure_session(&session_id).await;
    let existing = store.get_work_state(&session_id).await.unwrap_or_default();
    store
        .update_work_state(&session_id, |work| {
            work.worker.status = WorkerStatus::Planning;
            work.worker.current_item_id = None;
            work.worker.last_started_at = Some(Utc::now());
            if let Some(auto_run) = auto_run_override {
                work.worker.auto_run = auto_run;
            }
        })
        .await?;
    let goal = existing
        .goal
        .clone()
        .or_else(|| {
            existing
                .inbox
                .iter()
                .find(|item| item.status == InboxStatus::Pending)
                .map(|item| item.message.clone())
        })
        .ok_or_else(|| {
            Error::Gateway(format!("Session '{session_id}' has no goal to plan from"))
        })?;
    let should_queue = existing.worker.run_requested
        || auto_run_override == Some(true)
        || existing.worker.auto_run;
    let checklist = match plan(runtime, &goal, &existing).await {
        Ok(checklist) => checklist,
        Err(error) => {
            store
                .update_work_state(&session_id, |work| {
                    work.worker.status = WorkerStatus::Blocked;
                    work.worker.current_item_id = None;
                    work.worker.last_finished_at = Some(Utc::now());
                    work.worker.last_error = Some(error.to_string());
                })
                .await?;
            return Err(error);
        }
    };
    let updated = store
        .update_work_state(&session_id, |work| {
            work.goal = Some(goal.clone());
            work.checklist = checklist.clone();
            for inbox in &mut work.inbox {
                if inbox.status == InboxStatus::Pending {
                    inbox.status = InboxStatus::Processed;
                    inbox.processed_at = Some(Utc::now());
                }
            }
            if let Some(auto_run) = auto_run_override {
                work.worker.auto_run = auto_run;
            }
            if work.worker.auto_run || should_queue {
                work.worker.run_requested = true;
            }
            work.worker.status = WorkerStatus::Idle;
            work.worker.current_item_id = None;
            work.worker.last_finished_at = Some(Utc::now());
            work.worker.last_error = None;
        })
        .await?;
    Ok(updated)
}

fn execution_prompt(work: &SessionWorkState, item: &ChecklistItem, goal: &str) -> String {
    let remaining = work
        .checklist
        .iter()
        .filter(|entry| entry.status == ChecklistStatus::Pending && entry.id != item.id)
        .map(|entry| format!("- {}", entry.title))
        .collect::<Vec<_>>()
        .join("\n");
    include_str!("../../../prompts/session-work-execution.md")
        .replace("{goal}", goal)
        .replace("{item_title}", &item.title)
        .replace(
            "{item_details}",
            &item
                .details
                .as_ref()
                .map(|details| format!("\n  Details: {details}"))
                .unwrap_or_default(),
        )
        .replace("{brief}", &brief(work))
        .replace(
            "{remaining}",
            if remaining.is_empty() {
                "(none)"
            } else {
                &remaining
            },
        )
}

fn interpret(response: &str) -> (ChecklistStatus, String) {
    let trimmed = response.trim();
    let lower = trimmed.to_lowercase();
    if let Some(index) = lower.rfind("status: blocked") {
        let summary = trimmed[..index].trim();
        let reason = trimmed[index + "status: blocked".len()..]
            .trim()
            .trim_start_matches('-')
            .trim();
        let outcome = match (summary.is_empty(), reason.is_empty()) {
            (true, true) => "Blocked".to_string(),
            (true, false) => reason.to_string(),
            (false, true) => summary.to_string(),
            (false, false) => format!("{summary}\nBlocked: {reason}"),
        };
        return (ChecklistStatus::Blocked, outcome);
    }
    let summary = lower
        .rfind("status: done")
        .map(|index| trimmed[..index].trim().to_string())
        .unwrap_or_else(|| trimmed.to_string());
    (
        ChecklistStatus::Done,
        if summary.is_empty() {
            "Completed".to_string()
        } else {
            summary
        },
    )
}

async fn register_item(
    runtime: &OxAgentRuntime,
    session_id: &str,
    item_id: &str,
) -> Result<(String, String)> {
    let generation = runtime.generation();
    let parent = format!("scheduled-work:{session_id}");
    if runtime.runs().snapshot(&parent).await?.is_none() {
        runtime
            .runs()
            .register(RunTicket {
                run_id: parent.clone(),
                session_id: Some(session_id.to_string()),
                kind: RunKind::ScheduledWork,
                parent_run_id: None,
                generation_id: generation.id,
                created_at: Utc::now(),
            })
            .await?;
        runtime
            .runs()
            .transition(&parent, RunStatus::Running)
            .await?;
    }
    let child = format!("{parent}:{item_id}:{}", uuid::Uuid::new_v4());
    runtime
        .runs()
        .register(RunTicket {
            run_id: child.clone(),
            session_id: Some(session_id.to_string()),
            kind: RunKind::ScheduledWork,
            parent_run_id: Some(parent.clone()),
            generation_id: generation.id,
            created_at: Utc::now(),
        })
        .await?;
    runtime
        .runs()
        .transition(&child, RunStatus::Running)
        .await?;
    Ok((parent, child))
}

async fn finish_item(runtime: &OxAgentRuntime, parent: &str, child: &str, status: RunStatus) {
    let _ = runtime.runs().transition(child, status).await;
    let _ = runtime.runs().remove(child).await;
    let _ = runtime.runs().transition(parent, status).await;
    let _ = runtime.runs().remove(parent).await;
}

pub(crate) async fn execute(runtime: OxAgentRuntime, session_id: String, item_id: String) {
    let Some(work) = runtime.store().get_work_state(&session_id).await else {
        return;
    };
    let Some(item) = work
        .checklist
        .iter()
        .find(|item| item.id == item_id)
        .cloned()
    else {
        return;
    };
    let goal = work
        .goal
        .clone()
        .unwrap_or_else(|| "No goal set".to_string());
    let (parent, child) = match register_item(&runtime, &session_id, &item_id).await {
        Ok(ids) => ids,
        Err(error) => {
            tracing::warn!(%error, session = %session_id, "failed to supervise scheduled work");
            return;
        }
    };
    let generation = runtime.generation();
    let cancellation = runtime
        .runs()
        .cancellation_token(&child)
        .await
        .unwrap_or_else(CancellationToken::new);
    // Kept out of the bindings so the epilogue can tell an operator cancel
    // from a run failure after the run settles.
    let run_cancellation = cancellation.clone();
    let pause = runtime.runs().pause_signal(&child).await;
    let prompt = execution_prompt(&work, &item, &goal);
    // Grug Agents (P0): scheduled work items delegate like any other run —
    // the item's turn can spawn subagents without a swarm launch.
    let swarm = generation
        .swarm
        .for_chat_run(
            &session_id,
            &child,
            &generation.config.security,
            cancellation.clone(),
        )
        .await;
    let bindings = agent::RunBindings {
        run_id: child.clone(),
        generation_id: generation.id,
        cancellation,
        pause,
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
    };
    let result = tokio::time::timeout(
        ITEM_TIMEOUT,
        generation.agents.process_message_with_bindings(
            session_id.clone(),
            &prompt,
            "background",
            None,
            None,
            bindings,
        ),
    )
    .await;
    let interpreted = match result {
        Ok(Ok((_, response))) => Ok(interpret(&response.content)),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err("checklist item execution timed out".to_string()),
    };
    let blocker_followup = interpreted.as_ref().ok().and_then(|(status, outcome)| {
        (*status == ChecklistStatus::Blocked)
            .then(|| format!("Blocked on '{}': {}", item.title, outcome.trim()))
    });
    let operator_cancelled = run_cancellation.is_cancelled();
    let now = Utc::now();
    let _ = runtime
        .store()
        .update_work_state(&session_id, |work| {
            if let Some(existing) = work.checklist.iter_mut().find(|entry| entry.id == item_id) {
                match &interpreted {
                    Ok((status, outcome)) => {
                        existing.status = *status;
                        existing.outcome = Some(outcome.clone());
                        existing.updated_at = now;
                        work.worker.last_error = None;
                    }
                    // An operator cancel is not a failure: the item blocked
                    // with a named outcome and the worker's last_error keeps
                    // whatever preceded the stop.
                    Err(_) if operator_cancelled => {
                        existing.status = ChecklistStatus::Blocked;
                        existing.outcome = Some(CANCELLED_OUTCOME.to_string());
                        existing.updated_at = now;
                    }
                    Err(error) => {
                        existing.status = ChecklistStatus::Blocked;
                        existing.outcome = Some(error.clone());
                        existing.updated_at = now;
                        work.worker.last_error = Some(error.clone());
                    }
                }
            }
            if let Some(message) = &blocker_followup {
                let normalized = normalize(message);
                let duplicate = work.inbox.iter().any(|entry| {
                    entry.status == InboxStatus::Pending && normalize(&entry.message) == normalized
                });
                if !duplicate {
                    work.inbox
                        .push(InboxItem::pending(message.clone(), Some("worker")));
                }
            }
            let has_pending = work
                .checklist
                .iter()
                .any(|item| item.status == ChecklistStatus::Pending);
            let has_blocked = work
                .checklist
                .iter()
                .any(|item| item.status == ChecklistStatus::Blocked);
            // An operator cancel ends the work pass: the worker parks — the
            // next pending item waits for an explicit resume instead of
            // launching under the stop.
            work.worker.status = if operator_cancelled {
                WorkerStatus::Blocked
            } else if has_pending {
                WorkerStatus::Idle
            } else if has_blocked {
                WorkerStatus::Blocked
            } else {
                WorkerStatus::Idle
            };
            work.worker.current_item_id = None;
            work.worker.last_finished_at = Some(now);
            if operator_cancelled {
                work.worker.paused = true;
                work.worker.run_requested = false;
            } else {
                work.worker.run_requested = has_pending;
            }
        })
        .await;
    let terminal = if operator_cancelled {
        RunStatus::Cancelled
    } else if interpreted.is_ok() {
        RunStatus::Completed
    } else {
        RunStatus::Failed
    };
    finish_item(&runtime, &parent, &child, terminal).await;
}

/// The operator-stop contract for scheduled session work, mirroring the goal
/// park ("stop means stop working on it"): an operator stop parks the worker —
/// auto-run off, no queued demand — so neither the next pending checklist item
/// nor the next schedule tick undoes the stop. The cadence resumes only on an
/// explicit arm (Continue / the autonomous toggle). Returns whether the
/// session had work state to park.
pub async fn park_for_operator_stop(
    runtime: &OxAgentRuntime,
    session_id: &str,
) -> shared::error::Result<bool> {
    let session_id = session_id.to_string();
    // Existence check first: update_work_state fabricates a default state,
    // and parking must not create work state for a plain chat session.
    let Some(_) = runtime.store().get_work_state(&session_id).await else {
        return Ok(false);
    };
    runtime
        .store()
        .update_work_state(&session_id, |work| {
            work.worker.paused = true;
            work.worker.auto_run = false;
            work.worker.run_requested = false;
            // Blocked + no demand is the state `tick` stands down on, and it
            // is what the epilogue records for the cancelled item itself.
            if matches!(
                work.worker.status,
                WorkerStatus::Running | WorkerStatus::Planning
            ) {
                work.worker.status = WorkerStatus::Blocked;
            }
        })
        .await?;
    Ok(true)
}

fn evaluate_schedules(work: &mut SessionWorkState, now: DateTime<Utc>) -> Result<bool> {
    let mut changed = false;
    for schedule in &mut work.scheduled_tasks {
        if schedule.enabled && schedule.next_run_at.is_none() {
            schedule.next_run_at = Some(crate::schedule::next_scheduled_time(
                &schedule.schedule,
                now,
            )?);
            changed = true;
        }
    }
    for index in 0..work.scheduled_tasks.len() {
        let due = work.scheduled_tasks[index]
            .next_run_at
            .is_some_and(|at| work.scheduled_tasks[index].enabled && at <= now);
        if !due {
            continue;
        }
        let task = work.scheduled_tasks[index].clone();
        // A parked worker (operator stop) holds the cadence: the due task
        // keeps its bookkeeping — last/next run advance below — but launches
        // nothing, so a stop is not undone by the next tick. `paused` is the
        // latch, not `auto_run`: schedules created without arming the driver
        // must keep firing, and an explicit arm (Continue / the autonomous
        // toggle) clears the latch and lets the next due fire normally.
        let triggered = if !work.worker.paused {
            match task.delivery {
                ScheduledTaskDelivery::Task => {
                    let key = normalize(&task.title);
                    if work.checklist.iter().any(|item| {
                        matches!(
                            item.status,
                            ChecklistStatus::Pending | ChecklistStatus::InProgress
                        ) && normalize(&item.title) == key
                    }) {
                        false
                    } else {
                        work.checklist.push(ChecklistItem::pending_with_guidance(
                            task.title,
                            Some(task.prompt),
                            task.guidance_ids,
                        ));
                        true
                    }
                }
                ScheduledTaskDelivery::Inbox => {
                    let key = normalize(&task.prompt);
                    if work.inbox.iter().any(|item| {
                        item.status == InboxStatus::Pending && normalize(&item.message) == key
                    }) {
                        false
                    } else {
                        work.inbox
                            .push(InboxItem::pending(task.prompt, Some(SCHEDULE_SOURCE)));
                        true
                    }
                }
            }
        } else {
            false
        };
        let schedule = &mut work.scheduled_tasks[index];
        schedule.last_run_at = Some(now);
        schedule.next_run_at = Some(crate::schedule::next_scheduled_time(
            &schedule.schedule,
            now,
        )?);
        if triggered {
            work.worker.run_requested = true;
        }
        changed = true;
    }
    Ok(changed)
}

pub(crate) async fn tick(runtime: &OxAgentRuntime) -> Result<()> {
    for session_id in runtime.store().work_sessions().await? {
        let now = Utc::now();
        let action = {
            let Some(mut work) = runtime.store().get_work_state(&session_id).await else {
                continue;
            };
            let changed = evaluate_schedules(&mut work, now)?;
            let action = if matches!(
                work.worker.status,
                WorkerStatus::Planning | WorkerStatus::Running
            ) || (work.worker.status == WorkerStatus::Blocked
                && !work.worker.run_requested)
                || (!work.worker.auto_run && !work.worker.run_requested)
            {
                None
            } else if work
                .inbox
                .iter()
                .any(|item| item.status == InboxStatus::Pending)
            {
                Some(None)
            } else if let Some(item) = work
                .checklist
                .iter()
                .find(|item| item.status == ChecklistStatus::Pending)
            {
                Some(Some(item.id.clone()))
            } else {
                work.worker.run_requested = false;
                None
            };
            if changed {
                runtime.store().set_work_state(&session_id, work).await?;
            }
            action
        };
        match action {
            Some(None) => {
                refresh(runtime, &session_id, None).await?;
            }
            Some(Some(item_id)) => {
                runtime
                    .store()
                    .update_work_state(&session_id, |work| {
                        if let Some(item) = work.checklist.iter_mut().find(|item| {
                            item.id == item_id && item.status == ChecklistStatus::Pending
                        }) {
                            item.status = ChecklistStatus::InProgress;
                            item.updated_at = Utc::now();
                            work.worker.status = WorkerStatus::Running;
                            work.worker.current_item_id = Some(item_id.clone());
                        }
                    })
                    .await?;
                if runtime
                    .store()
                    .get_work_state(&session_id)
                    .await
                    .is_some_and(|work| {
                        work.checklist.iter().any(|item| {
                            item.id == item_id && item.status == ChecklistStatus::InProgress
                        })
                    })
                {
                    let runtime = runtime.clone();
                    tokio::spawn(async move {
                        execute(runtime, session_id, item_id).await;
                    });
                }
            }
            None => {}
        }
    }
    Ok(())
}

pub(crate) async fn next_delay(runtime: &OxAgentRuntime) -> Result<Duration> {
    let fallback = Duration::from_secs(
        runtime
            .generation()
            .config
            .gateway
            .runtime
            .effective()
            .background_refresh_seconds,
    );
    let Some(next) = runtime.store().next_scheduled_run(&Utc::now()).await? else {
        return Ok(fallback);
    };
    Ok(next
        .signed_duration_since(Utc::now())
        .to_std()
        .unwrap_or(Duration::ZERO)
        .min(fallback))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RuntimeBuilder;
    use chrono::TimeZone;
    use memory::ScheduledTask;

    #[test]
    fn interpret_preserves_blocker_reason() {
        let (status, outcome) =
            interpret("Inspected the failure.\nSTATUS: blocked - waiting on access");
        assert_eq!(status, ChecklistStatus::Blocked);
        assert_eq!(
            outcome,
            "Inspected the failure.\nBlocked: waiting on access"
        );
    }

    #[test]
    fn interpret_done_defaults_when_response_only_has_status() {
        let (status, outcome) = interpret("STATUS: done");
        assert_eq!(status, ChecklistStatus::Done);
        assert_eq!(outcome, "Completed");
    }

    #[test]
    fn evaluate_schedules_delivers_due_inbox_once_and_advances_time() {
        let now = Utc.with_ymd_and_hms(2026, 7, 30, 12, 0, 0).unwrap();
        let mut schedule = ScheduledTask::new(
            "Review",
            "Review the open work",
            "* * * * *",
            Vec::new(),
            Some(now - chrono::Duration::minutes(1)),
        );
        schedule.delivery = ScheduledTaskDelivery::Inbox;
        let mut work = SessionWorkState {
            scheduled_tasks: vec![schedule],
            ..Default::default()
        };

        assert!(evaluate_schedules(&mut work, now).unwrap());
        assert_eq!(work.inbox.len(), 1);
        assert!(work.worker.run_requested);
        assert_eq!(
            work.scheduled_tasks[0].next_run_at,
            Some(now + chrono::Duration::minutes(1))
        );

        work.worker.run_requested = false;
        assert!(!evaluate_schedules(&mut work, now).unwrap());
        assert_eq!(work.inbox.len(), 1);
    }

    #[test]
    fn evaluate_schedules_parked_worker_holds_the_cadence() {
        let now = Utc.with_ymd_and_hms(2026, 7, 30, 12, 0, 0).unwrap();
        let mut schedule = ScheduledTask::new(
            "Review",
            "Review the open work",
            "* * * * *",
            Vec::new(),
            Some(now - chrono::Duration::minutes(1)),
        );
        schedule.delivery = ScheduledTaskDelivery::Inbox;
        // Parked (the state an operator stop leaves behind): the due schedule
        // keeps its bookkeeping but launches nothing, so a stop is not undone
        // by the next tick.
        let mut work = SessionWorkState {
            scheduled_tasks: vec![schedule],
            worker: shared::session_work::SessionWorkerState {
                paused: true,
                ..Default::default()
            },
            ..Default::default()
        };

        assert!(evaluate_schedules(&mut work, now).unwrap());
        assert!(work.inbox.is_empty());
        assert!(!work.worker.run_requested);
        assert_eq!(
            work.scheduled_tasks[0].next_run_at,
            Some(now + chrono::Duration::minutes(1))
        );

        // An explicit arm clears the latch and the next due fires normally.
        let later = now + chrono::Duration::minutes(1);
        work.worker.paused = false;
        assert!(evaluate_schedules(&mut work, later).unwrap());
        assert_eq!(work.inbox.len(), 1);
        assert!(work.worker.run_requested);
    }

    #[tokio::test]
    async fn park_for_operator_stop_parks_an_armed_worker_and_needs_existing_state() {
        let workspace = tempfile::tempdir().unwrap();
        let mut config = config::Config::default();
        config.agent.workspace = workspace.path().to_path_buf();
        config.agent.memory_path = std::path::PathBuf::from("memory.db");
        let store = Arc::new(memory::Store::from(
            memory::Memory::load_persistent(workspace.path().join("memory.db"))
                .await
                .unwrap(),
        ));
        let runtime = RuntimeBuilder::from_config_and_store(config, store.clone())
            .build()
            .await
            .unwrap();
        let session_id = "session-park".to_string();

        // No work state: the park must not fabricate one.
        assert!(!runtime
            .park_work_for_operator_stop(&session_id)
            .await
            .unwrap());
        assert!(store.get_work_state(&session_id).await.is_none());

        store
            .update_work_state(&session_id, |work| {
                work.worker.auto_run = true;
                work.worker.run_requested = true;
                work.worker.status = WorkerStatus::Running;
            })
            .await
            .unwrap();

        assert!(runtime
            .park_work_for_operator_stop(&session_id)
            .await
            .unwrap());
        let work = store.get_work_state(&session_id).await.unwrap();
        assert!(!work.worker.auto_run);
        assert!(!work.worker.run_requested);
        assert!(work.worker.paused);
        assert_eq!(work.worker.status, WorkerStatus::Blocked);
    }
}
