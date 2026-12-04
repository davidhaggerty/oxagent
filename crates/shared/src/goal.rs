//! Session goal model — the durable target row behind goal mode.
//!
//! A session goal is one row per session: the objective text, a lifecycle
//! status, optional budgets, usage counters, a continuation-iteration counter,
//! and the latest verification. The slash command, REST routes, and desktop
//! chip are thin surfaces over `runtime::goal`; this module owns the shared
//! shapes and the lifecycle state machine so every surface validates the same
//! transitions.

use serde::{Deserialize, Serialize};

use crate::types::Timestamp;

/// The channel stamped on goal-driven continuation runs — the durable "this
/// run was goal-driven" marker the drain driver, the accounting, and the
/// agent's autonomy gate read back. Lives here (not in `runtime::goal`) so
/// the agent crate can key its goal-run surface off it without a cycle.
pub const GOAL_CHANNEL: &str = "goal";

/// Machine-readable refusal codes a goal write carries as its message prefix.
/// The gateway maps them to `409 CONFLICT`: an operator verb that cannot
/// apply to this goal is a conflict with the goal's state, not a server
/// failure (a 500 reads as a crash instead). One source of truth
/// for the runtime's refusal messages and the gateway's status mapping.
pub const GOAL_BUDGET_EXHAUSTED: &str = "goal_budget_exhausted";
pub const GOAL_CONTINUATION_DISABLED: &str = "goal_continuation_disabled";

/// Every refusal code above, for the gateway's match.
pub const GOAL_REFUSAL_CODES: [&str; 2] = [GOAL_BUDGET_EXHAUSTED, GOAL_CONTINUATION_DISABLED];

/// The refusal code a message carries, `None` for an ordinary error. The
/// codes are distinctive enough that a substring match is exact — the runtime
/// composes its refusals as `<code>: <the action that would work>`, and the
/// gateway lifts the code into its own response field while the variant's
/// display prefix ("Agent error: …") stays untouched for every other error.
pub fn goal_refusal_code(message: &str) -> Option<&'static str> {
    GOAL_REFUSAL_CODES
        .into_iter()
        .find(|code| message.contains(code))
}

/// Goal lifecycle status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {
    /// The goal drives autonomous continuation.
    Active,
    /// Parked by the operator, a stop, or the failure auto-pause.
    Paused,
    /// The token budget ran out; an operator budget raise or explicit resume
    /// revives it.
    BudgetLimited,
    /// Verified complete — terminal until cleared or replaced.
    Complete,
}

impl GoalStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::BudgetLimited => "budget_limited",
            Self::Complete => "complete",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "active" => Some(Self::Active),
            "paused" => Some(Self::Paused),
            "budget_limited" => Some(Self::BudgetLimited),
            "complete" => Some(Self::Complete),
            _ => None,
        }
    }
}

/// Legal lifecycle transitions. `complete` is terminal until cleared or
/// replaced; `budget_limited` only revives through an operator budget raise
/// or explicit resume.
pub fn transition_allowed(from: GoalStatus, to: GoalStatus) -> bool {
    use GoalStatus::*;
    match (from, to) {
        // Identity — an idempotent re-write of the same status.
        (Active, Active)
        | (Paused, Paused)
        | (BudgetLimited, BudgetLimited)
        | (Complete, Complete) => true,
        // Park / resume.
        (Active, Paused) | (Paused, Active) => true,
        // Budget exhausted / raised.
        (Active, BudgetLimited) | (BudgetLimited, Active) => true,
        // Completion — machine-verified or operator-accepted. A parked goal
        // can complete because the operator who can see the work is finished
        // outranks the loop that has nothing left to do.
        (Active, Complete) | (Paused, Complete) | (BudgetLimited, Complete) => true,
        // Everything else (leaving `complete`, `budget_limited` → `paused`)
        // is rejected.
        _ => false,
    }
}

/// Why a goal is parked. Persisted on the row (`paused_reason`) so the card
/// can explain the park and offer the action that would actually help —
/// `GoalParkReason` is a code, the human sentence is `paused_detail`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalParkReason {
    /// The operator's pause verb (`/goal pause`, the card's Pause, the PATCH).
    Operator,
    /// Stop / Esc during a run — the run was cancelled and the goal parks
    /// with it.
    OperatorStop,
    /// `[goal] max_iterations` (or the per-goal `iteration_ceiling`) reached.
    IterationCap,
    /// `[goal] failure_pause_threshold` consecutive failed/no-progress runs.
    FailureThreshold,
    /// `[goal] failure_pause_threshold` consecutive completion-verifier
    /// infrastructure failures — a dead verifier, not a judgement on the work.
    VerifierUnavailable,
    /// `[goal] reject_pause_threshold` consecutive completion-verifier
    /// **rejects** on cycles that landed no work — the verifier kept judging
    /// the work not done and the loop kept changing nothing.
    RejectStreak,
    /// `[goal] window_cycle_park_threshold` consecutive `max_iterations`
    /// windows without a completion — the soft park for unbounded window
    /// cycling on an unbudgeted goal (each window "succeeds", so the failure
    /// streak never sees it). A resume grants a new window, as with a cap.
    WindowCycling,
    /// A view-triggered seed from `oxagent.objective` metadata (the lazy
    /// backfill on the goal read). Dormant by construction: a read must
    /// never arm the drain — the card's Resume is the explicit arm.
    Seeded,
}

impl GoalParkReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Operator => "operator",
            Self::OperatorStop => "operator_stop",
            Self::IterationCap => "iteration_cap",
            Self::FailureThreshold => "failure_threshold",
            Self::VerifierUnavailable => "verifier_unavailable",
            Self::RejectStreak => "reject_streak",
            Self::WindowCycling => "window_cycling",
            Self::Seeded => "seeded",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "operator" => Some(Self::Operator),
            "operator_stop" => Some(Self::OperatorStop),
            "iteration_cap" => Some(Self::IterationCap),
            "failure_threshold" => Some(Self::FailureThreshold),
            "verifier_unavailable" => Some(Self::VerifierUnavailable),
            "reject_streak" => Some(Self::RejectStreak),
            "window_cycling" => Some(Self::WindowCycling),
            "seeded" => Some(Self::Seeded),
            _ => None,
        }
    }
}

/// Where a completion verdict came from. The audit table answers "did a
/// machine verify this, or did the operator accept it?" — the card renders
/// `✓ verified` vs `Accepted by operator` from the same column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalVerificationSource {
    #[default]
    Verifier,
    /// The operator's Mark complete — an acceptance, not a machine verdict.
    /// The row's `run_id` stays `NULL`, so it can never suppress a future
    /// verification of a run.
    Operator,
    /// The session's finished todo checklist (the `verify_enabled = false`
    /// completion path).
    Checklist,
}

impl GoalVerificationSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Verifier => "verifier",
            Self::Operator => "operator",
            Self::Checklist => "checklist",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "verifier" => Some(Self::Verifier),
            "operator" => Some(Self::Operator),
            "checklist" => Some(Self::Checklist),
            _ => None,
        }
    }
}

/// One durable session goal row (`session_goals`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionGoal {
    pub session_id: String,
    pub objective: String,
    /// Operator-set or generated short label (chip title).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub status: GoalStatus,
    /// `None` = unbounded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<i64>,
    #[serde(default)]
    pub tokens_used: i64,
    #[serde(default)]
    pub time_used_seconds: i64,
    /// Continuation iterations consumed.
    #[serde(default)]
    pub iteration: i64,
    /// The most recent run observed on this goal (drain/bookkeeping watermark).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_id: Option<String>,
    /// The latest run's terminal status, when observed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_status: Option<String>,
    /// The most recent run whose usage was folded into the counters — the
    /// accounting watermark (idempotent accounting across worker ticks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_accounted_run_id: Option<String>,
    /// Consecutive failed continuations (failure auto-pause counter).
    #[serde(default)]
    pub consecutive_failures: i32,
    /// Consecutive completion-verifier infrastructure failures (verifier
    /// outage auto-pause counter). Reset whenever the verifier records a
    /// verdict — an alive verifier, pass or fail, clears it.
    #[serde(default)]
    pub consecutive_verifier_failures: i32,
    /// Consecutive completion-verifier **rejects** on cycles that changed no
    /// files — recorded verdicts of `passed: false` where the run called no
    /// workspace-writing tool. The failure streak cannot bound these (a
    /// productive run resets it), so the reject streak carries its own
    /// auto-pause threshold (`[goal] reject_pause_threshold`); reset by a
    /// pass, restarted at 1 by a cycle that did land work, and cleared by a
    /// resume and a fresh `set`.
    #[serde(default)]
    pub consecutive_verdict_rejects: i32,
    /// Consecutive `max_iterations` terminal windows without a completion.
    /// Each window lands work (commits) so the failure streak resets and
    /// never sees the cycling; this counter is what the drain's soft park
    /// ([`GoalParkReason::WindowCycling`], `[goal]
    /// window_cycle_park_threshold`) counts. A completed window resets it;
    /// so do a resume and a fresh `set`.
    #[serde(default)]
    pub consecutive_window_cycles: i32,
    /// Why the goal is parked (`None` when it is not parked) — the structured
    /// code the card maps to a reason-aware action set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_reason: Option<GoalParkReason>,
    /// The human sentence behind `paused_reason`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_detail: Option<String>,
    /// When the goal parked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_at: Option<Timestamp>,
    /// Per-goal continuation cap, `None` = `[goal] max_iterations`. A resume
    /// of a cap-parked goal grants another window here (`iteration +` the
    /// configured cap) instead of resetting `iteration` — the card's history
    /// stays true and the grant is durable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iteration_ceiling: Option<i64>,
    /// How many operator resumes this goal has needed. Survives the counter
    /// resets a resume grants, so a goal that keeps parking is visible
    /// ("resumed ×3") rather than hidden.
    #[serde(default)]
    pub resume_count: i64,
    /// How many times the goal driver **auto**-resumed this goal from a
    /// failure-threshold park (autonomous sessions only; `[goal]
    /// auto_resume_max` bounds it, a completed continuation resets it).
    /// Distinct from `resume_count`, which counts operator resumes.
    #[serde(default)]
    pub auto_resume_count: i32,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl SessionGoal {
    /// Whether the token budget is set and the usage has reached it.
    pub fn budget_exhausted(&self) -> bool {
        self.token_budget
            .is_some_and(|budget| budget > 0 && self.tokens_used >= budget)
    }

    /// Park the row: status `paused` plus the structured reason trio. The
    /// caller owns the status transition and the change-log event; this is
    /// the shared field write so every park path stamps the same columns.
    pub fn park(&mut self, reason: GoalParkReason, detail: &str) {
        self.status = GoalStatus::Paused;
        self.paused_reason = Some(reason);
        self.paused_detail = Some(detail.trim().to_string());
        self.paused_at = Some(chrono::Utc::now());
    }

    /// Clear the park fields — every transition out of `paused` /
    /// `budget_limited` does this, so a stale reason can never ride a live
    /// goal.
    pub fn clear_park(&mut self) {
        self.paused_reason = None;
        self.paused_detail = None;
        self.paused_at = None;
    }

    /// The continuation cap in force: the per-goal ceiling when set, else the
    /// configured `max_iterations`.
    pub fn iteration_cap(&self, configured_max: u32) -> i64 {
        self.iteration_ceiling.unwrap_or(configured_max as i64)
    }

    /// Short chip label: the title when set, else the first line of the
    /// objective cut to `max_chars`.
    pub fn display_title(&self, max_chars: usize) -> String {
        if let Some(title) = self
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            return crate::text::compact(title, max_chars);
        }
        let first_line = self
            .objective
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("");
        crate::text::ellipsize(first_line.trim(), max_chars)
    }
}

/// One append-only goal change-log row (`session_goal_events`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionGoalEvent {
    pub id: i64,
    pub session_id: String,
    /// `set | status_updated | cleared | usage_accounted | run_started |
    /// run_finished | verification | auto_paused`
    pub kind: String,
    #[serde(default)]
    pub payload_json: String,
    pub created_at: Timestamp,
}

/// One completion verdict (`session_goal_verifications`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionGoalVerification {
    pub id: String,
    pub session_id: String,
    pub iteration: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    pub passed: bool,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_action: Option<String>,
    /// `verifier | operator | checklist` — who passed judgement.
    #[serde(default)]
    pub source: GoalVerificationSource,
    pub created_at: Timestamp,
}

/// Strict verifier output shape. The verifier prompt demands exactly this
/// JSON; anything unparsable is an infrastructure failure (fail-closed).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalVerificationVerdict {
    pub passed: bool,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_action: Option<String>,
}

/// `GET /api/v1/sessions/:id/goal` response body.
#[derive(Debug, Clone, Serialize)]
pub struct SessionGoalView {
    pub goal: SessionGoal,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_verification: Option<SessionGoalVerification>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<SessionGoalEvent>,
    /// Computed for an `active` goal: the guard that will stop the next drain
    /// pass (`active_run`, `pending_operator_input`, `iteration_ceiling`,
    /// `failure_streak`, `budget`, `continuation_disabled`), `None` when the
    /// next pass will fire. A parked goal reports `None` — its
    /// `paused_reason` is the answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_by: Option<String>,
    /// The operator-facing sentence behind a `pending_operator_input` block:
    /// which queued message the loop is held on, how long it has been waiting,
    /// and how many launches have died. Present only for that guard, and only
    /// when the item can be read — the panel falls back to `blocked_by`'s own
    /// name otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_detail: Option<String>,
}

/// `PATCH /api/v1/sessions/:id/goal` body. Absent fields are left unchanged;
/// `token_budget: null` clears the budget (an explicit `token_budget` key with
/// a number raises/lowers it and revives a `budget_limited` goal).
/// `status: "complete"` is the operator's Mark complete — an acceptance, not
/// a machine verdict — and `note` is its optional acceptance sentence.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionGoalPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub objective: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<GoalStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<Option<i64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The acceptance sentence recorded with an operator completion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_round_trips() {
        for status in [
            GoalStatus::Active,
            GoalStatus::Paused,
            GoalStatus::BudgetLimited,
            GoalStatus::Complete,
        ] {
            assert_eq!(GoalStatus::parse(status.as_str()), Some(status));
        }
        assert_eq!(GoalStatus::parse("bogus"), None);
    }

    #[test]
    fn lifecycle_transitions_match_the_state_machine() {
        // Operator lifecycle.
        assert!(transition_allowed(GoalStatus::Active, GoalStatus::Paused));
        assert!(transition_allowed(GoalStatus::Paused, GoalStatus::Active));
        // Budget.
        assert!(transition_allowed(
            GoalStatus::Active,
            GoalStatus::BudgetLimited
        ));
        assert!(transition_allowed(
            GoalStatus::BudgetLimited,
            GoalStatus::Active
        ));
        // Completion — verified, or operator-accepted from any parked state.
        assert!(transition_allowed(GoalStatus::Active, GoalStatus::Complete));
        assert!(transition_allowed(GoalStatus::Paused, GoalStatus::Complete));
        assert!(transition_allowed(
            GoalStatus::BudgetLimited,
            GoalStatus::Complete
        ));
        // Complete is terminal until cleared.
        assert!(!transition_allowed(
            GoalStatus::Complete,
            GoalStatus::Active
        ));
        assert!(!transition_allowed(
            GoalStatus::Complete,
            GoalStatus::Paused
        ));
        assert!(!transition_allowed(
            GoalStatus::Complete,
            GoalStatus::BudgetLimited
        ));
        // Strict corners.
        assert!(!transition_allowed(
            GoalStatus::BudgetLimited,
            GoalStatus::Paused
        ));
    }

    #[test]
    fn park_reason_round_trips() {
        for reason in [
            GoalParkReason::Operator,
            GoalParkReason::OperatorStop,
            GoalParkReason::IterationCap,
            GoalParkReason::FailureThreshold,
            GoalParkReason::VerifierUnavailable,
        ] {
            assert_eq!(GoalParkReason::parse(reason.as_str()), Some(reason));
        }
        assert_eq!(GoalParkReason::parse("bogus"), None);
    }

    #[test]
    fn verification_source_round_trips() {
        for source in [
            GoalVerificationSource::Verifier,
            GoalVerificationSource::Operator,
            GoalVerificationSource::Checklist,
        ] {
            assert_eq!(GoalVerificationSource::parse(source.as_str()), Some(source));
        }
        assert_eq!(GoalVerificationSource::parse("bogus"), None);
        // A row written before the column existed reads as a machine verdict.
        assert_eq!(
            GoalVerificationSource::default(),
            GoalVerificationSource::Verifier
        );
    }

    #[test]
    fn park_stamps_and_clear_erases_the_reason_trio() {
        let mut goal = goal_with(GoalStatus::Active, None, 0);
        goal.park(
            GoalParkReason::VerifierUnavailable,
            "verifier unavailable (3)",
        );
        assert_eq!(goal.status, GoalStatus::Paused);
        assert_eq!(
            goal.paused_reason,
            Some(GoalParkReason::VerifierUnavailable)
        );
        assert_eq!(
            goal.paused_detail.as_deref(),
            Some("verifier unavailable (3)")
        );
        assert!(goal.paused_at.is_some());
        goal.clear_park();
        assert!(goal.paused_reason.is_none());
        assert!(goal.paused_detail.is_none());
        assert!(goal.paused_at.is_none());
    }

    #[test]
    fn iteration_cap_prefers_the_per_goal_ceiling() {
        let mut goal = goal_with(GoalStatus::Active, None, 0);
        assert_eq!(goal.iteration_cap(25), 25);
        goal.iteration_ceiling = Some(40);
        assert_eq!(goal.iteration_cap(25), 40);
    }

    #[test]
    fn budget_exhaustion_math() {
        let mut goal = goal_with(GoalStatus::Active, Some(1_000), 999);
        assert!(!goal.budget_exhausted());
        goal.tokens_used = 1_000;
        assert!(goal.budget_exhausted());
        goal.token_budget = None;
        assert!(!goal.budget_exhausted());
    }

    #[test]
    fn display_title_prefers_title_then_first_line() {
        let mut goal = goal_with(GoalStatus::Active, None, 0);
        goal.objective = "first line\nsecond line".into();
        assert_eq!(goal.display_title(24), "first line");
        goal.title = Some("short label".into());
        assert_eq!(goal.display_title(24), "short label");
    }

    fn goal_with(status: GoalStatus, budget: Option<i64>, used: i64) -> SessionGoal {
        let now = chrono::Utc::now();
        SessionGoal {
            session_id: "s1".into(),
            objective: "obj".into(),
            title: None,
            status,
            token_budget: budget,
            tokens_used: used,
            time_used_seconds: 0,
            iteration: 0,
            last_run_id: None,
            last_run_status: None,
            last_accounted_run_id: None,
            consecutive_failures: 0,
            consecutive_verifier_failures: 0,
            consecutive_verdict_rejects: 0,
            consecutive_window_cycles: 0,
            paused_reason: None,
            paused_detail: None,
            paused_at: None,
            iteration_ceiling: None,
            resume_count: 0,
            auto_resume_count: 0,
            created_at: now,
            updated_at: now,
        }
    }
}
