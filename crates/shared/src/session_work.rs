use crate::types::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Execution status for a checklist item managed by the always-on worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChecklistStatus {
    Pending,
    InProgress,
    Done,
    Blocked,
}

/// A single actionable step in a session checklist.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChecklistItem {
    pub id: String,
    pub title: String,
    pub details: Option<String>,
    #[serde(default)]
    pub guidance_ids: Vec<String>,
    pub status: ChecklistStatus,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub outcome: Option<String>,
}

impl ChecklistItem {
    pub fn pending(title: impl Into<String>, details: Option<impl Into<String>>) -> Self {
        Self::pending_with_guidance(title, details, Vec::<String>::new())
    }

    pub fn pending_with_guidance(
        title: impl Into<String>,
        details: Option<impl Into<String>>,
        guidance_ids: Vec<String>,
    ) -> Self {
        let now = chrono::Utc::now();
        Self {
            id: Uuid::new_v4().to_string(),
            title: title.into(),
            details: details.map(|detail| detail.into()),
            guidance_ids,
            status: ChecklistStatus::Pending,
            created_at: now,
            updated_at: now,
            outcome: None,
        }
    }
}

/// Processing state for a queued inbox message.
///
/// `Failed` is terminal-for-the-loop: the message spent its retry budget and
/// was parked. It is deliberately distinct from `Processed` (which would claim
/// the message ran) and from `Pending` (which holds the session's goal loop
/// waiting on work nothing will ever launch).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxStatus {
    Pending,
    Processed,
    Failed,
}

impl InboxStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Processed => "processed",
            Self::Failed => "failed",
        }
    }
}

/// A user message or external event queued for checklist updates.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxItem {
    pub id: String,
    pub message: String,
    pub source: Option<String>,
    pub status: InboxStatus,
    pub created_at: Timestamp,
    pub processed_at: Option<Timestamp>,
    /// The sending client's channel ("desktop", "api", …), captured so the
    /// followup waiter's spawned run stays visible to the client that queued
    /// the message. `None` on items queued before the field existed and by
    /// runtime-internal queues; those runs default to the REST channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    /// How many times this item has been launched. The retry budget
    /// (`[gateway.runtime] inbox_max_attempts`, widened for an autonomous
    /// session) is spent when this reaches the session's effective budget.
    #[serde(default)]
    pub attempts: u32,
    /// When the last launch attempt started, so a retry waits out the backoff
    /// instead of re-dialing a provider that is still failing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_attempt_at: Option<Timestamp>,
}

impl InboxItem {
    pub fn pending(message: impl Into<String>, source: Option<impl Into<String>>) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            message: message.into(),
            source: source.map(|value| value.into()),
            status: InboxStatus::Pending,
            created_at: chrono::Utc::now(),
            processed_at: None,
            channel: None,
            attempts: 0,
            last_attempt_at: None,
        }
    }

    /// Whether this item is waiting for a launch — the state that holds the
    /// session's goal loop.
    pub fn is_pending(&self) -> bool {
        self.status == InboxStatus::Pending
    }

    /// Whether the followup waiter may launch this item: only a steer/followup
    /// the operator queued for a model turn. Other sources (`worker`,
    /// `runtime_schedule`) are consumed by their own machinery.
    pub fn is_queued_operator_input(&self) -> bool {
        matches!(self.source.as_deref(), Some("inject") | Some("followup"))
    }
}

/// Whether a session's inbox holds queued operator input — a steer or followup
/// the operator queued for the next model turn and still waiting to launch.
///
/// One definition for the three places that must agree about it: the goal
/// loop's continuation guard (a continuation must never jump ahead of the
/// operator's queued words), the goal read's `blocked_by` explanation, and the
/// gateway's inbox sweep — which is what guarantees such an item does launch,
/// rather than sitting `pending` and holding the loop forever.
pub fn pending_queued_input(inbox: &[InboxItem]) -> bool {
    inbox
        .iter()
        .any(|item| item.is_pending() && item.is_queued_operator_input())
}

/// Worker status for an always-on session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerStatus {
    Idle,
    Planning,
    Running,
    Blocked,
}

/// Mutable state for the background worker attached to a session.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionWorkerState {
    pub status: WorkerStatus,
    pub auto_run: bool,
    pub run_requested: bool,
    pub current_item_id: Option<String>,
    pub last_started_at: Option<Timestamp>,
    pub last_finished_at: Option<Timestamp>,
    pub last_error: Option<String>,
    /// Operator-parked latch: set by an explicit stop (composer Stop, board
    /// Cancel), distinct from `auto_run == false` — a parked worker holds both
    /// the checklist driver and the schedule cadence until an explicit arm
    /// (Continue / the autonomous toggle), so a stop is never undone by the
    /// next tick.
    #[serde(default)]
    pub paused: bool,
}

impl Default for SessionWorkerState {
    fn default() -> Self {
        Self {
            status: WorkerStatus::Idle,
            auto_run: false,
            run_requested: false,
            current_item_id: None,
            last_started_at: None,
            last_finished_at: None,
            last_error: None,
            paused: false,
        }
    }
}

/// A reusable guidance hint for always-on work. Selected by token overlap and
/// injected into the session mission brief; not an Agent Skill.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionGuidance {
    pub id: String,
    pub name: String,
    pub guidance: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl SessionGuidance {
    pub fn new(name: impl Into<String>, guidance: impl Into<String>, tags: Vec<String>) -> Self {
        let now = chrono::Utc::now();
        Self {
            id: Uuid::new_v4().to_string(),
            name: name.into(),
            guidance: guidance.into(),
            tags,
            created_at: now,
            updated_at: now,
        }
    }
}

/// Delivery target for a scheduled background task.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduledTaskDelivery {
    #[default]
    Task,
    Inbox,
}

/// A recurring background task stored with the session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduledTask {
    pub id: String,
    pub title: String,
    pub prompt: String,
    pub schedule: String,
    #[serde(default)]
    pub delivery: ScheduledTaskDelivery,
    #[serde(default)]
    pub guidance_ids: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub last_run_at: Option<Timestamp>,
    pub next_run_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl ScheduledTask {
    pub fn new(
        title: impl Into<String>,
        prompt: impl Into<String>,
        schedule: impl Into<String>,
        guidance_ids: Vec<String>,
        next_run_at: Option<Timestamp>,
    ) -> Self {
        let now = chrono::Utc::now();
        Self {
            id: Uuid::new_v4().to_string(),
            title: title.into(),
            prompt: prompt.into(),
            schedule: schedule.into(),
            delivery: ScheduledTaskDelivery::Task,
            guidance_ids,
            enabled: true,
            last_run_at: None,
            next_run_at,
            created_at: now,
            updated_at: now,
        }
    }
}

/// Persistent work state for a session: goal, checklist, inbox, and worker status.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionWorkState {
    pub goal: Option<String>,
    pub checklist: Vec<ChecklistItem>,
    pub inbox: Vec<InboxItem>,
    pub guidance: Vec<SessionGuidance>,
    pub scheduled_tasks: Vec<ScheduledTask>,
    pub worker: SessionWorkerState,
}

fn default_true() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructor_defaults_across_work_state_types() {
        // The constructors' real contract: pending status, empty/default
        // wiring, and the enabled/delivery defaults on schedules.
        let item = ChecklistItem::pending("Inspect logs", Some("Find first failing request"));
        assert_eq!(item.status, ChecklistStatus::Pending);
        assert_eq!(item.outcome, None);
        assert!(item.guidance_ids.is_empty());

        let inbox = InboxItem::pending("New production alert", Some("pager"));
        assert_eq!(inbox.status, InboxStatus::Pending);
        assert_eq!(inbox.processed_at, None);

        let guidance = SessionGuidance::new(
            "Deploy triage",
            "Check the latest deployment and inspect logs before editing code.",
            vec!["ops".to_string(), "deploy".to_string()],
        );
        assert_eq!(guidance.name, "Deploy triage");
        assert_eq!(guidance.tags.len(), 2);

        let schedule = ScheduledTask::new(
            "Morning review",
            "Review open production work and queue the next action.",
            "0 9 * * 1-5",
            vec!["guidance-1".to_string()],
            Some(chrono::Utc::now()),
        );
        assert!(schedule.enabled);
        assert_eq!(schedule.delivery, ScheduledTaskDelivery::Task);
        assert_eq!(schedule.guidance_ids, vec!["guidance-1".to_string()]);
    }
}
