//! The session goal runtime (`runtime::goal`).
//!
//! A session goal is a durable row: the objective text, a lifecycle status
//! (`active`/`paused`/`budget_limited`/`complete`), optional budgets, usage
//! counters, a continuation-iteration counter, and the latest verification.
//! The `/goal` slash command, the goal REST routes, the CLI, and the desktop
//! chip are thin surfaces over this module — every write validates the same
//! state machine and appends the same change-log events, so the surfaces
//! cannot drift.
//!
//! The objective text is mirrored into `oxagent.objective` session metadata
//! (written here on every objective change) so the stable-brief injection in
//! `build_session_brief_parts` keeps its prefix-cache semantics unchanged.

use crate::OxAgentRuntime;
use serde::Serialize;
use shared::error::{Error, Result};
use shared::goal::{
    transition_allowed, GoalParkReason, GoalStatus, GoalVerificationSource,
    GoalVerificationVerdict, SessionGoal, SessionGoalPatch, SessionGoalVerification,
    SessionGoalView,
};
use shared::types::{apply_objective, set_objective_locked};

/// The channel stamped on continuation runs — the durable "this run was
/// goal-driven" marker the drain driver and accounting read back. Canonical
/// definition in `shared::goal` so the agent's autonomy gate keys the same
/// string without a dependency on this crate.
pub use shared::goal::GOAL_CHANNEL;

/// The continuation send: an ordinary OxLoop run whose message names the
/// goal as the work. Model-only — never rendered as an operator message
/// beyond the persisted transcript. The autonomy line states the gate the
/// runner enforces anyway (no plan mode, no `question` on the goal surface):
/// the model should decide and act, not park the loop on an ask.
pub(crate) const GOAL_CONTINUATION_MESSAGE: &str = "Continue working toward the session goal.\n\n\
    You are running autonomously on this goal: do not ask clarifying questions and do not \
    request plan mode — make reasonable decisions yourself and act on them.";

/// Bound on the originating-context slice pinned at goal-set time — enough to
/// carry a presented plan, small enough never to become a second transcript.
const GOAL_CONTEXT_CHARS: usize = 4_000;

/// How many goal events the status view returns.
const VIEW_EVENT_LIMIT: usize = 20;

/// The acceptance note an operator completion carries when none is given.
pub(crate) const OPERATOR_ACCEPTANCE_NOTE: &str = "operator accepted";

/// Why the goal drain's next pass will not fire a continuation for an
/// `active` goal. One source of truth for three surfaces: the resume
/// preflight below (which refuses only on the blocks an operator cannot clear
/// with this verb), the computed `blocked_by` on the goal read, and the
/// `goal.blocked` wire event. A parked goal reports no block — its park
/// reason is the answer.
///
/// Mirrors `goal_drain::process_goal_session`'s guard order, so a read never
/// disagrees with the loop. `verifier_unavailable` is deliberately absent: a
/// verifier outage does not stop the loop (verification is fail-closed for
/// *completion*, not for continuation) — it parks the goal at the outage
/// threshold, and that park reason is what the card shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalBlock {
    /// A run is live on the session (operator-driven or a previous
    /// continuation).
    ActiveRun,
    /// Queued operator input (a steer or followup inbox item) is the next
    /// turn — operator words outrank the loop.
    PendingOperatorInput,
    /// The continuation cap is reached; the next pass parks the goal.
    IterationCeiling,
    /// The failure streak is at `[goal] failure_pause_threshold`; the next
    /// pass parks the goal.
    FailureStreak,
    /// The token budget is spent.
    Budget,
    /// `[goal] continuation_enabled = false`.
    ContinuationDisabled,
    /// The process is fd-starved (`shared::fd::FD_STARVED_USAGE`): the loop
    /// sheds continuations — the EMFILE load-shedding rule — until the
    /// pressure drops on its own. Not a park: the tick simply proceeds once
    /// descriptors free up, so a resume has nothing to clear.
    FdPressure,
    /// The previous continuation failed; the drain is spacing the next
    /// attempt (exponential, minutes at most) instead of re-dialing a
    /// failing provider on every 3s tick. Self-clearing like the fd shed:
    /// once the window passes the next tick proceeds, so a resume has
    /// nothing to clear.
    Backoff,
}

impl GoalBlock {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ActiveRun => "active_run",
            Self::PendingOperatorInput => "pending_operator_input",
            Self::IterationCeiling => "iteration_ceiling",
            Self::FailureStreak => "failure_streak",
            Self::Budget => "budget",
            Self::ContinuationDisabled => "continuation_disabled",
            Self::FdPressure => "fd_pressure",
            Self::Backoff => "retry_backoff",
        }
    }

    /// Whether an operator resume clears this block. The rest are refused by
    /// the preflight: a resume that cannot change the outcome would be a 200
    /// that does nothing — the bug the parked-goal report was about.
    pub const fn clearable_by_resume(self) -> bool {
        matches!(self, Self::IterationCeiling | Self::FailureStreak)
    }
}

/// One continuation window: what `[goal] max_iterations` allows, or the
/// per-goal ceiling an earlier resume granted.
pub fn continuation_window(runtime: &OxAgentRuntime, goal: &SessionGoal) -> i64 {
    goal.iteration_cap(runtime.generation().config.goal.max_iterations)
}

/// The two blocks a resume cannot clear — the preflight refusals. Shared with
/// [`goal_block`] so the preflight and the computed read cannot disagree about
/// what an operator verb can actually change.
fn unrestorable_block(runtime: &OxAgentRuntime, goal: &SessionGoal) -> Option<GoalBlock> {
    if !runtime.generation().config.goal.continuation_enabled {
        return Some(GoalBlock::ContinuationDisabled);
    }
    if goal.budget_exhausted() {
        return Some(GoalBlock::Budget);
    }
    None
}

/// The guard that will stop the next pass, `None` when the next pass fires.
/// Best-effort read (an active-run probe + the work-state inbox), not a hot
/// path — the operator surface, not the loop.
pub async fn goal_block(
    runtime: &OxAgentRuntime,
    session_id: &str,
    goal: &SessionGoal,
) -> Option<GoalBlock> {
    if goal.status != GoalStatus::Active {
        return None;
    }
    if let Some(block) = unrestorable_block(runtime, goal) {
        return Some(block);
    }
    let config = &runtime.generation().config.goal;
    if goal.iteration >= continuation_window(runtime, goal) {
        return Some(GoalBlock::IterationCeiling);
    }
    if config.failure_pause_threshold > 0
        && goal.consecutive_failures >= config.failure_pause_threshold as i32
    {
        return Some(GoalBlock::FailureStreak);
    }
    if runtime.runs().session_has_active_run(session_id).await {
        return Some(GoalBlock::ActiveRun);
    }
    if has_pending_operator_input(runtime, session_id).await {
        return Some(GoalBlock::PendingOperatorInput);
    }
    None
}

/// The operator-input probe `goal_block` needs — the same predicate the drain's
/// guard uses: a queued steer/followup still waiting to launch. Deliberately
/// *not* "any pending inbox item": a schedule- or worker-delivered item is
/// another driver's work, so counting it would let a message nothing will ever
/// launch hold the loop forever.
async fn has_pending_operator_input(runtime: &OxAgentRuntime, session_id: &str) -> bool {
    runtime
        .sessions()
        .work_state(&session_id.to_string())
        .await
        .map(|work| shared::session_work::pending_queued_input(&work.inbox))
        .unwrap_or(false)
}

/// The queued message a `pending_operator_input` block is waiting on, rendered
/// as the operator-facing sentence the goal panel shows: which message, how
/// long it has been waiting, and how many launches have already died. `None`
/// when the block is not that guard, or the inbox read finds nothing — the
/// panel then falls back to the guard's own name.
///
/// The point is honesty: `pending operator input` reads as "the operator owes
/// the loop something" when the real state is "a message you queued is not
/// running", which the operator has no other way to see.
async fn pending_input_detail(runtime: &OxAgentRuntime, session_id: &str) -> Option<String> {
    let work = runtime
        .sessions()
        .work_state(&session_id.to_string())
        .await?;
    let item = work
        .inbox
        .iter()
        .find(|item| item.is_pending() && item.is_queued_operator_input())?;
    let preview = message_preview(&item.message);
    let age = humanize_age(chrono::Utc::now() - item.created_at);
    let mut detail = format!("queued {age} ago · \"{preview}\"");
    if item.attempts > 0 {
        detail.push_str(&format!(
            " · {} failed launch{}",
            item.attempts,
            if item.attempts == 1 { "" } else { "es" }
        ));
    }
    Some(detail)
}

/// The queued message's opening words, one line, bounded — the panel shows the
/// full objective and the inbox modal shows the full message, so this is only
/// enough to recognize which message the loop is held on.
fn message_preview(message: &str) -> String {
    let flat: String = message
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect();
    let trimmed = flat.trim();
    const PREVIEW_CHARS: usize = 80;
    if trimmed.chars().count() <= PREVIEW_CHARS {
        return trimmed.to_string();
    }
    let head: String = trimmed.chars().take(PREVIEW_CHARS).collect();
    format!("{}…", head.trim_end())
}

/// A coarse age ("45s", "12m", "1h 13m", "2d") — a wait an operator reads at a
/// glance, not a precise duration.
fn humanize_age(age: chrono::Duration) -> String {
    let seconds = age.num_seconds().max(0);
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return format!("{minutes}m");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return format!("{hours}h {}m", minutes % 60);
    }
    format!("{}d", hours / 24)
}

/// What an operator patch actually did. `changed: false` is the honest answer
/// for an identity patch (already `active`) that used to return a silent 200
/// the client toasted as "Goal resumed"; `granted_iterations` is the window a
/// resume bought. Serialized flat over the goal row — every existing field
/// keeps its place on the wire, the two effect fields are additive.
#[derive(Debug, Clone, Serialize)]
pub struct GoalPatchOutcome {
    #[serde(flatten)]
    pub goal: SessionGoal,
    pub changed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub granted_iterations: Option<i64>,
}

impl GoalPatchOutcome {
    fn changed(goal: SessionGoal) -> Self {
        Self {
            goal,
            changed: true,
            granted_iterations: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Reads
// ---------------------------------------------------------------------------

/// The session's goal row, lazily seeded from a locked `oxagent.objective`.
///
/// A session pinned before goal mode (or by the swarm bootstrap's objective
/// PATCH) has the metadata mirror but no row; the first goal-surface touch
/// upgrades it in place — budgets NULL, counters zero, status **paused**
/// (`GoalParkReason::Seeded`). Seeding rides the READ path, so it must never
/// arm the drain: a month-old thread opened again would otherwise launch an
/// autonomous run on first view. The metadata key remains the injection
/// source either way; the card's Resume is the explicit arm.
pub async fn get_or_seed_goal(
    runtime: &OxAgentRuntime,
    session_id: &str,
) -> Result<Option<SessionGoal>> {
    let store = runtime.store();
    if let Some(goal) = store.session_goal(&session_id.to_string()).await? {
        return Ok(Some(goal));
    }
    let Some(meta) = runtime.sessions().metadata(&session_id.to_string()).await else {
        return Ok(None);
    };
    let Some(objective) = shared::types::session_objective(&meta) else {
        return Ok(None);
    };
    if !shared::types::objective_is_locked(&meta) {
        return Ok(None);
    }
    let now = chrono::Utc::now();
    let mut goal = SessionGoal {
        session_id: session_id.to_string(),
        objective,
        title: None,
        status: GoalStatus::Paused,
        token_budget: None,
        tokens_used: 0,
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
    };
    goal.park(
        GoalParkReason::Seeded,
        "Seeded from this session's locked objective — resume to start working it.",
    );
    store.save_session_goal(&goal).await?;
    store
        .record_goal_event(
            &session_id.to_string(),
            "set",
            serde_json::json!({"seeded_from": "locked objective metadata"}),
        )
        .await?;
    Ok(Some(goal))
}

/// The full operator view: row + latest verification + recent events + the
/// computed block (why the next continuation will not fire, for a live goal).
pub async fn goal_state(
    runtime: &OxAgentRuntime,
    session_id: &str,
) -> Result<Option<SessionGoalView>> {
    let Some(goal) = get_or_seed_goal(runtime, session_id).await? else {
        return Ok(None);
    };
    let store = runtime.store();
    let latest_verification = store
        .latest_goal_verification(&session_id.to_string())
        .await?;
    let events = store
        .goal_events(&session_id.to_string(), VIEW_EVENT_LIMIT)
        .await?;
    let block = goal_block(runtime, session_id, &goal).await;
    let blocked_by = block.map(|block| block.as_str().to_string());
    // Only the operator-input block gets an explanation: the other guards name
    // themselves (a live run, a spent budget, a reached ceiling), while "queued
    // operator input" is the one the operator cannot see for themselves.
    let blocked_detail = match block {
        Some(GoalBlock::PendingOperatorInput) => pending_input_detail(runtime, session_id).await,
        _ => None,
    };
    Ok(Some(SessionGoalView {
        goal,
        latest_verification,
        events,
        blocked_by,
        blocked_detail,
    }))
}

// ---------------------------------------------------------------------------
// Writes
// ---------------------------------------------------------------------------

/// Set or replace the objective. Replacing resets usage and iteration (a
/// new objective is a new goal), re-arms the status to `active`,
/// and drops the previous goal's recorded verdicts — verification state is
/// goal-scoped in meaning even though the rows are session-keyed, so a new
/// goal starts unverified and the first continuation never rides a stale
/// verdict.
/// Derive a display title from a raw objective (desktop-freeze F5): the
/// first non-empty line, markdown decorations stripped, ellipsized to 60
/// chars. Deliberately sync-cheap — the model-summarized alternative would
/// put a provider call on the goal-set path — and fail-safe: anything
/// degenerate yields `None`, and the card/pill fall back to the raw
/// objective exactly as before.
pub fn derive_goal_title(objective: &str) -> Option<String> {
    let line = objective
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    // Strip the common single-line decorations (headings, emphasis, inline
    // code) so "# **Build** the `parser`" reads as a label, not markup.
    let stripped: String = line
        .chars()
        .filter(|c| !matches!(c, '*' | '_' | '`' | '#' | '>'))
        .collect();
    let collapsed = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(shared::text::ellipsize(trimmed, 60))
}

pub async fn set_goal(
    runtime: &OxAgentRuntime,
    session_id: &str,
    objective: &str,
    title: Option<String>,
) -> Result<SessionGoal> {
    let objective = objective.trim();
    if objective.is_empty() {
        return Err(Error::Agent("goal objective cannot be empty".to_string()));
    }
    ensure_session(runtime, session_id).await?;
    let store = runtime.store();
    let existing = store.session_goal(&session_id.to_string()).await?;
    let replaced = existing.is_some();
    let now = chrono::Utc::now();
    let budget = runtime.generation().config.goal.default_token_budget;
    let goal = SessionGoal {
        session_id: session_id.to_string(),
        objective: objective.to_string(),
        // The card's short label (F5): when the operator didn't
        // name the goal, derive one from the objective so the expanded card
        // can show a header + a collapsed full-objective instead of the
        // entire raw text.
        title: title
            .filter(|t| !t.trim().is_empty())
            .or_else(|| derive_goal_title(objective)),
        status: GoalStatus::Active,
        token_budget: budget,
        tokens_used: 0,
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
        created_at: existing.as_ref().map(|g| g.created_at).unwrap_or(now),
        updated_at: now,
    };
    store.save_session_goal(&goal).await?;
    store
        .clear_goal_verifications(&session_id.to_string())
        .await?;
    write_objective_mirror(runtime, session_id, Some(objective)).await?;
    // A deictic objective ("this plan", "that document") cannot be resolved
    // from its text alone — a verifier grading the literal reading can never
    // pass it. Pin the transcript slice the objective pointed at (the last
    // assistant message — the presented plan, report, or proposal) as the
    // goal's originating context, which the verifier reads at verdict time.
    let origin_context: Option<String> = runtime
        .store()
        .get_history(&session_id.to_string())
        .await
        .iter()
        .rev()
        .find(|message| message.role == memory::MessageRole::Assistant)
        .map(|message| shared::text::ellipsize(message.content.trim(), GOAL_CONTEXT_CHARS))
        .filter(|context| !context.is_empty());
    if let Err(error) = runtime
        .sessions()
        .update_metadata(&session_id.to_string(), |meta| {
            shared::types::apply_goal_context(meta, origin_context.as_deref());
        })
        .await
    {
        tracing::warn!(target: "goal", session = %session_id, error = %error, "could not pin the goal's originating context");
    }
    store
        .record_goal_event(
            &session_id.to_string(),
            "set",
            serde_json::json!({
                "objective_preview": shared::text::ellipsize(objective, 120),
                "replaced": replaced,
                "token_budget": goal.token_budget,
            }),
        )
        .await?;
    if replaced {
        // The stale-todos fix (harness review item 5): the old objective's
        // checklist means nothing under the new one — a green N/N badge
        // beside a failing verification sends the operator in the wrong
        // direction, and the completion gate's open-todos nudge would push
        // the next iteration at finished work. An empty list removes the
        // metadata key, so the new goal starts unchecklisted.
        if let Err(error) = runtime
            .sessions()
            .update_metadata(&session_id.to_string(), |meta| {
                shared::types::apply_todos(meta, &[]);
            })
            .await
        {
            tracing::warn!(target: "goal", session = %session_id, error = %error, "could not clear the replaced goal's todos");
        }
        // The replace narration (harness review item 6): the transcript read
        // "Goal complete" then "verification failed" with nothing in between
        // — one system line connects them, and the desktop renders persisted
        // system notes as the centered divider.
        runtime
            .sessions()
            .append_message(
                &session_id.to_string(),
                memory::Message::system(
                    "Goal replaced · prior objective closed; new objective armed; verification restarts",
                ),
            )
            .await;
    }
    emit_goal_event(
        runtime,
        session_id,
        &goal,
        "status_changed",
        None,
        Some("goal set"),
    );
    // A fresh goal is a transition the drain acts on immediately (its first
    // iteration fires with no run at all) — wake it instead of waiting out
    // the tick, mirroring the resume/verify wakes (otherwise the ack says
    // "Goal set" while the first run waits on the interval).
    crate::goal_drain::wake();
    Ok(goal)
}

/// Remove the goal: the row goes, the objective unpins (current `/goal clear`
/// semantics), and the change log keeps the audit trail (row delete cascades
/// only with the session).
pub async fn clear_goal(runtime: &OxAgentRuntime, session_id: &str) -> Result<bool> {
    let store = runtime.store();
    let removed = store.remove_session_goal(&session_id.to_string()).await?;
    // The originating context belongs to the objective — it goes when the
    // goal goes.
    let _ = runtime
        .sessions()
        .update_metadata(&session_id.to_string(), |meta| {
            shared::types::apply_goal_context(meta, None);
        })
        .await;
    let had_objective = runtime
        .sessions()
        .metadata(&session_id.to_string())
        .await
        .as_ref()
        .and_then(shared::types::session_objective)
        .is_some();
    if had_objective {
        write_objective_mirror(runtime, session_id, None).await?;
    }
    if removed || had_objective {
        store
            .record_goal_event(&session_id.to_string(), "cleared", serde_json::json!({}))
            .await?;
    }
    Ok(removed || had_objective)
}

/// Apply an operator patch: objective replacement, validated status
/// transitions, budget raise/clear, title, and the operator's Mark complete
/// (with its optional acceptance note). Absent fields are unchanged.
pub async fn patch_goal(
    runtime: &OxAgentRuntime,
    session_id: &str,
    patch: SessionGoalPatch,
) -> Result<GoalPatchOutcome> {
    if let Some(objective) = patch
        .objective
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        // An objective change is a full replace; a status/budget in the same
        // patch applies on top of the fresh row.
        let mut goal = set_goal(runtime, session_id, objective, patch.title.clone()).await?;
        if let Some(status) = patch.status {
            if status == GoalStatus::Complete {
                return complete_from_operator(runtime, session_id, patch.note)
                    .await
                    .map(GoalPatchOutcome::changed);
            }
            if status == GoalStatus::Active {
                return resume_goal(runtime, session_id, goal).await;
            }
            transition(
                runtime,
                session_id,
                &mut goal,
                status,
                "patched with new objective",
                (status == GoalStatus::Paused).then_some(GoalParkReason::Operator),
            )
            .await?;
        }
        return Ok(GoalPatchOutcome::changed(goal));
    }

    let store = runtime.store();
    let Some(mut goal) = get_or_seed_goal(runtime, session_id).await? else {
        return Err(Error::Agent(format!(
            "session {session_id} has no goal to patch — set one with `/goal <text>`"
        )));
    };

    if let Some(title) = &patch.title {
        goal.title = Some(title.trim())
            .filter(|t| !t.is_empty())
            .map(str::to_string);
        goal.updated_at = chrono::Utc::now();
        store.save_session_goal(&goal).await?;
    }

    if let Some(budget_patch) = &patch.token_budget {
        match *budget_patch {
            Some(budget) if budget > 0 => {
                goal.token_budget = Some(budget);
            }
            Some(0) | Some(_) => {
                return Err(Error::Agent(
                    "goal token_budget must be a positive integer (null clears the budget)"
                        .to_string(),
                ));
            }
            None => {
                goal.token_budget = None;
            }
        }
        goal.updated_at = chrono::Utc::now();
        store.save_session_goal(&goal).await?;
        store
            .record_goal_event(
                &session_id.to_string(),
                "status_updated",
                serde_json::json!({"budget_set": goal.token_budget}),
            )
            .await?;
        // A raise (or clear) that puts the budget back in reach revives a
        // budget-limited goal — the operator's explicit intent.
        if goal.status == GoalStatus::BudgetLimited && !goal.budget_exhausted() {
            transition(
                runtime,
                session_id,
                &mut goal,
                GoalStatus::Active,
                "budget raised",
                None,
            )
            .await?;
            // The revived goal must start now, not up to a tick later.
            crate::goal_drain::wake();
        }
    }

    if let Some(status) = patch.status {
        if status == GoalStatus::Complete {
            return complete_from_operator(runtime, session_id, patch.note)
                .await
                .map(GoalPatchOutcome::changed);
        }
        if status == GoalStatus::Active {
            return resume_goal(runtime, session_id, goal).await;
        }
        transition(
            runtime,
            session_id,
            &mut goal,
            status,
            "operator patch",
            (status == GoalStatus::Paused).then_some(GoalParkReason::Operator),
        )
        .await?;
    }

    Ok(GoalPatchOutcome {
        goal,
        changed: true,
        granted_iterations: None,
    })
}

/// Resume with an explicit effect contract. `PATCH {status: "active"}` on a
/// parked goal is an **operator override** — "try again, and here is what I
/// granted" — not a bare status flip:
///
/// 1. **Preflight.** A block this verb cannot clear (the budget is spent,
///    continuation is switched off) is refused with a code + the action that
///    would work, instead of a 200 that does nothing.
/// 2. **Grant.** The streak that caused the park is cleared, and a cap-parked
///    goal gets another window (`iteration_ceiling = iteration + cap`), so
///    the next pass cannot park it for the same reason. `resume_count` grows.
/// 3. **Wake.** The drain gets a pass now instead of up to a tick later.
/// 4. **Answer honestly.** `changed: false` for an already-active goal — the
///    identity patch used to return a silent 200 the client toasted as
///    "Goal resumed".
async fn resume_goal(
    runtime: &OxAgentRuntime,
    session_id: &str,
    mut goal: SessionGoal,
) -> Result<GoalPatchOutcome> {
    let store = runtime.store();
    if goal.status == GoalStatus::Active {
        // An identity patch changes nothing, and the client must not claim it
        // did: "Goal resumed — status active" for a no-op was half of the
        // operator's "I clicked and nothing happened".
        return Ok(GoalPatchOutcome {
            goal,
            changed: false,
            granted_iterations: None,
        });
    }
    // The state machine outranks the preflight: reviving a `complete` goal is
    // an illegal edge, and reporting "raise the budget" for it would send the
    // operator after the wrong problem (`complete` is revived only by Replace
    // or Clear).
    if !transition_allowed(goal.status, GoalStatus::Active) {
        return Err(Error::Agent(format!(
            "illegal goal transition {} → active (operator patch)",
            goal.status.as_str()
        )));
    }
    // Preflight the blocks this verb cannot clear — a 200 that does nothing
    // is the bug, so the refusal comes before any write.
    if let Some(block) = unrestorable_block(runtime, &goal) {
        return Err(Error::Agent(refusal_message(block)));
    }
    if goal.status != GoalStatus::Paused {
        // `budget_limited` with headroom: the operator's resume is the same
        // intent as the budget raise, and the drain takes it from here.
        transition(
            runtime,
            session_id,
            &mut goal,
            GoalStatus::Active,
            "operator patch",
            None,
        )
        .await?;
        crate::goal_drain::wake();
        return Ok(GoalPatchOutcome {
            goal,
            changed: true,
            granted_iterations: None,
        });
    }

    let cap = runtime.generation().config.goal.max_iterations as i64;
    let lowered_by_cap = goal.paused_reason == Some(GoalParkReason::IterationCap)
        || goal.iteration >= continuation_window(runtime, &goal);
    let cleared_streaks = goal.consecutive_failures
        + goal.consecutive_verifier_failures
        + goal.consecutive_verdict_rejects;
    goal.consecutive_failures = 0;
    goal.consecutive_verifier_failures = 0;
    goal.consecutive_verdict_rejects = 0;
    goal.resume_count += 1;
    let granted_iterations = lowered_by_cap.then(|| {
        goal.iteration_ceiling = Some(goal.iteration + cap);
        cap
    });
    transition(
        runtime,
        session_id,
        &mut goal,
        GoalStatus::Active,
        "operator resume",
        None,
    )
    .await?;
    store
        .record_goal_event(
            &session_id.to_string(),
            "resumed",
            serde_json::json!({
                "granted_iterations": granted_iterations,
                "cleared_streaks": cleared_streaks,
                "paused_reason": goal.paused_reason.map(GoalParkReason::as_str),
                "resume_count": goal.resume_count,
            }),
        )
        .await?;
    // One decision point stays the drain's: never run a continuation inline
    // on the request thread.
    crate::goal_drain::wake();
    Ok(GoalPatchOutcome {
        goal,
        changed: true,
        granted_iterations,
    })
}

/// The refusal sentence for a block an operator resume cannot clear. The
/// leading token is the machine-readable code (`shared::goal::GOAL_REFUSAL_CODES`,
/// which the gateway lifts into the error body's `code` field and maps to
/// 409); the rest names the action that works.
fn refusal_message(block: GoalBlock) -> String {
    match block {
        GoalBlock::Budget => format!(
            "{}: the goal's token budget is spent — raise `token_budget` (or clear it) to \
             revive the goal",
            shared::goal::GOAL_BUDGET_EXHAUSTED
        ),
        GoalBlock::ContinuationDisabled => format!(
            "{}: goal continuation is switched off (`[goal] continuation_enabled = false`) — \
             a resume would not start anything; re-enable continuation first",
            shared::goal::GOAL_CONTINUATION_DISABLED
        ),
        // The clearable blocks never reach here; naming them keeps the
        // function total and the message honest if the gate is ever widened.
        other => format!(
            "goal cannot resume: it is blocked by {} — clear that first",
            other.as_str()
        ),
    }
}

/// The operator's Retry verification: a verifier outage parks a goal with
/// nothing wrong with the work, so the recovery must not cost a paid turn.
/// Clears the outage streak and wakes the drain, which re-verifies the last
/// terminal run before spending anything (verification is its own
/// watermark). A parked goal takes the resume path — the preflight, the grant,
/// and the wake are the same verb's job; an already-complete goal is a no-op.
pub async fn retry_verification(
    runtime: &OxAgentRuntime,
    session_id: &str,
) -> Result<Option<SessionGoal>> {
    let Some(goal) = get_or_seed_goal(runtime, session_id).await? else {
        return Ok(None);
    };
    if goal.status == GoalStatus::Complete {
        return Ok(Some(goal));
    }
    if goal.status != GoalStatus::Active {
        // Parked (or budget-limited): the resume preflight decides whether a
        // pass can run at all, and the wake it fires is the re-verification.
        let outcome = patch_goal(
            runtime,
            session_id,
            SessionGoalPatch {
                status: Some(GoalStatus::Active),
                ..Default::default()
            },
        )
        .await?;
        return Ok(Some(outcome.goal));
    }
    let mut goal = goal;
    if goal.consecutive_verifier_failures != 0 {
        goal.consecutive_verifier_failures = 0;
    }
    goal.updated_at = chrono::Utc::now();
    runtime.store().save_session_goal(&goal).await?;
    runtime
        .store()
        .record_goal_event(
            &session_id.to_string(),
            "verification",
            serde_json::json!({
                "retry_requested": true,
                "run_id": goal.last_run_id,
                "iteration": goal.iteration,
            }),
        )
        .await?;
    crate::goal_drain::wake();
    Ok(Some(goal))
}

/// Park the goal with a structured reason. The one write every park path
/// shares (operator pause, stop, the drain's three auto-parks), so the card
/// can always say *why*. Idempotent: a goal already parked at the same reason
/// is untouched — no write, no duplicate change-log entry (the cancel route
/// and the accounting pass both observe the same operator stop).
pub async fn park_goal(
    runtime: &OxAgentRuntime,
    session_id: &str,
    reason: GoalParkReason,
    detail: &str,
    honored_run: Option<&str>,
) -> Result<Option<SessionGoal>> {
    let Some(mut goal) = runtime
        .store()
        .session_goal(&session_id.to_string())
        .await?
    else {
        return Ok(None);
    };
    // The run whose cancellation this park answers is stamped as the goal's
    // `last_run_id` — the same "most recent run observed" field accounting
    // writes. It is the durable receipt that the stop has been honored: a
    // later pass folding that run's usage in (after the operator's resume)
    // reads it back and must not park the revived goal a second time.
    let mut stamped = false;
    if let Some(run_id) = honored_run.filter(|run_id| goal.last_run_id.as_deref() != Some(*run_id))
    {
        goal.last_run_id = Some(run_id.to_string());
        stamped = true;
    }
    let already = goal.status == GoalStatus::Paused && goal.paused_reason == Some(reason);
    if already {
        if stamped {
            goal.updated_at = chrono::Utc::now();
            runtime.store().save_session_goal(&goal).await?;
        }
        return Ok(Some(goal));
    }
    if goal.status == GoalStatus::Paused {
        // Already parked, different reason (or a legacy row with none): stamp
        // the reason without a status event — the status did not change.
        goal.park(reason, detail);
        goal.updated_at = chrono::Utc::now();
        runtime.store().save_session_goal(&goal).await?;
        runtime
            .store()
            .record_goal_event(
                &session_id.to_string(),
                "status_updated",
                serde_json::json!({
                    "to": GoalStatus::Paused.as_str(),
                    "reason": detail,
                    "paused_reason": reason.as_str(),
                }),
            )
            .await?;
        // The pause must be transcript-visible — parity with the "Goal
        // replaced" narration: an auto-park the operator never sees reads as
        // the loop dying silently (a transcript that ends at the last work
        // report never surfaces the three rejects and the park).
        // The desktop renders persisted system notes as centered dividers.
        runtime
            .sessions()
            .append_message(
                &session_id.to_string(),
                memory::Message::system(format!("Goal paused · {} — {}", reason.as_str(), detail)),
            )
            .await;
        return Ok(Some(goal));
    }
    transition(
        runtime,
        session_id,
        &mut goal,
        GoalStatus::Paused,
        detail,
        Some(reason),
    )
    .await?;
    runtime
        .sessions()
        .append_message(
            &session_id.to_string(),
            memory::Message::system(format!("Goal paused · {} — {}", reason.as_str(), detail)),
        )
        .await;
    Ok(Some(goal))
}

/// Park the goal because the operator stopped the run: resolves the run the
/// stop is about and passes it as the honored run, so the accounting pass that
/// later folds that run's usage in — after the operator's resume — does not
/// park the revived goal a second time.
///
/// The runtime owns the receipt because the run table does: the supervisor's
/// registry can already be clear for a run between its last loop iteration and
/// its row's finalize, and a missed receipt is exactly what re-parks a resumed
/// goal.
pub async fn park_for_operator_stop(
    runtime: &OxAgentRuntime,
    session_id: &str,
) -> Result<Option<SessionGoal>> {
    let honored = in_flight_run_id(runtime, session_id).await;
    park_goal(
        runtime,
        session_id,
        GoalParkReason::OperatorStop,
        "operator stopped the run",
        honored.as_deref(),
    )
    .await
}

/// The session's newest run while it is still in flight — the run a stop is
/// about. The run table is the source; the supervisor registry is the fallback
/// for a run the table has not registered yet.
async fn in_flight_run_id(runtime: &OxAgentRuntime, session_id: &str) -> Option<String> {
    let from_table = runtime
        .store()
        .list_agent_runs(&session_id.to_string(), 1, false)
        .await
        .unwrap_or_default()
        .into_iter()
        .next()
        .filter(|run| run.status == "running")
        .map(|run| run.run_id);
    if from_table.is_some() {
        return from_table;
    }
    shared::supervisor::RunSupervisor::session_runs(runtime.runs().as_ref(), session_id)
        .await
        .unwrap_or_default()
        .into_iter()
        .find(|snapshot| snapshot.status.is_active())
        .map(|snapshot| snapshot.ticket.run_id)
}

/// Pause the goal on the operator's explicit verb (`/goal pause`, the card's
/// Pause, the PATCH) — `park_goal` with the operator reason.
pub(crate) async fn pause_goal(
    runtime: &OxAgentRuntime,
    session_id: &str,
    reason: &str,
) -> Result<Option<SessionGoal>> {
    park_goal(runtime, session_id, GoalParkReason::Operator, reason, None).await
}

/// Complete the goal from the drain's checklist path: the session's todo
/// list is entirely done, which is completion evidence in itself. The
/// verifier stays authoritative whenever the checklist is not complete —
/// open items, or no checklist at all.
///
/// The verdict is recorded (`source = checklist`, `run_id = NULL`) so the
/// audit table and the card answer the basis question the same way they do
/// for a machine verdict or an operator acceptance — a checklist-completed
/// goal is not "verified".
pub(crate) async fn complete_goal(
    runtime: &OxAgentRuntime,
    session_id: &str,
    goal: &mut SessionGoal,
    reason: &str,
) -> Result<()> {
    let verification = SessionGoalVerification {
        id: uuid::Uuid::new_v4().to_string(),
        session_id: session_id.to_string(),
        iteration: goal.iteration,
        run_id: None,
        passed: true,
        reason: reason.to_string(),
        next_action: None,
        source: GoalVerificationSource::Checklist,
        created_at: chrono::Utc::now(),
    };
    runtime
        .store()
        .record_goal_verification(&verification)
        .await?;
    runtime
        .store()
        .record_goal_event(
            &session_id.to_string(),
            "verification",
            serde_json::json!({
                "passed": true,
                "reason": reason,
                "source": GoalVerificationSource::Checklist.as_str(),
                "iteration": goal.iteration,
            }),
        )
        .await?;
    transition(
        runtime,
        session_id,
        goal,
        GoalStatus::Complete,
        reason,
        None,
    )
    .await
}

/// The operator's Mark complete — the verb for a goal the operator can see is
/// finished while the verifier cannot confirm it. Writes an acceptance row
/// (`source = operator`, `run_id = NULL`, so it can never suppress a future
/// verification of a run), transitions the goal to `complete`, and leaves the
/// completion divider in the transcript. Legal from `active`, `paused`, and
/// `budget_limited`; idempotent on an already-complete goal.
pub async fn complete_from_operator(
    runtime: &OxAgentRuntime,
    session_id: &str,
    note: Option<String>,
) -> Result<SessionGoal> {
    let Some(mut goal) = get_or_seed_goal(runtime, session_id).await? else {
        return Err(Error::Agent(format!(
            "session {session_id} has no goal to complete — set one with `/goal <text>`"
        )));
    };
    if goal.status == GoalStatus::Complete {
        return Ok(goal);
    }
    if !transition_allowed(goal.status, GoalStatus::Complete) {
        return Err(Error::Agent(format!(
            "illegal goal transition {} → complete (operator accepted)",
            goal.status.as_str()
        )));
    }
    let reason = note
        .as_deref()
        .map(str::trim)
        .filter(|note| !note.is_empty())
        .unwrap_or(OPERATOR_ACCEPTANCE_NOTE)
        .to_string();
    let verification = SessionGoalVerification {
        id: uuid::Uuid::new_v4().to_string(),
        session_id: session_id.to_string(),
        iteration: goal.iteration,
        run_id: None,
        passed: true,
        reason: reason.clone(),
        next_action: None,
        source: GoalVerificationSource::Operator,
        created_at: chrono::Utc::now(),
    };
    runtime
        .store()
        .record_goal_verification(&verification)
        .await?;
    runtime
        .store()
        .record_goal_event(
            &session_id.to_string(),
            "verification",
            serde_json::json!({
                "passed": true,
                "reason": reason,
                "source": GoalVerificationSource::Operator.as_str(),
                "iteration": goal.iteration,
            }),
        )
        .await?;
    transition(
        runtime,
        session_id,
        &mut goal,
        GoalStatus::Complete,
        "operator accepted the goal",
        None,
    )
    .await?;
    append_completion_marker(runtime, session_id).await;
    Ok(goal)
}

/// The validated core transition: persists the row, appends the
/// `status_updated` event, and emits the wire event. `park` carries the
/// structured reason when the target is `paused`, and every transition off a
/// parked status clears the park fields so a stale reason can never ride a
/// live goal.
async fn transition(
    runtime: &OxAgentRuntime,
    session_id: &str,
    goal: &mut SessionGoal,
    to: GoalStatus,
    reason: &str,
    park: Option<GoalParkReason>,
) -> Result<()> {
    let from = goal.status;
    if from == to {
        return Ok(());
    }
    if !transition_allowed(from, to) {
        return Err(Error::Agent(format!(
            "illegal goal transition {} → {} ({reason})",
            from.as_str(),
            to.as_str()
        )));
    }
    match (to, park) {
        (GoalStatus::Paused, Some(code)) => goal.park(code, reason),
        (GoalStatus::Paused, None) => goal.status = to,
        _ => {
            goal.status = to;
            goal.clear_park();
        }
    }
    goal.updated_at = chrono::Utc::now();
    runtime.store().save_session_goal(goal).await?;
    runtime
        .store()
        .record_goal_event(
            &session_id.to_string(),
            "status_updated",
            serde_json::json!({
                "from": from.as_str(),
                "to": to.as_str(),
                "reason": reason,
                "paused_reason": goal.paused_reason.map(GoalParkReason::as_str),
            }),
        )
        .await?;
    emit_goal_event(
        runtime,
        session_id,
        goal,
        "status_changed",
        Some(reason),
        None,
    );
    if to == GoalStatus::Complete {
        emit_goal_event(runtime, session_id, goal, "completed", Some(reason), None);
    }
    Ok(())
}

/// The end-of-goal transcript row: the desktop renders persisted system notes
/// as dividers, so completion lands as a "Goal complete · <reason>" line
/// instead of trailing chat. The reason is the recorded verdict's — the
/// verifier's sentence, the checklist path's, or the operator's acceptance
/// note. Best-effort — a failed write never blocks the caller.
pub(crate) async fn append_completion_marker(runtime: &OxAgentRuntime, session_id: &str) {
    let reason = runtime
        .store()
        .latest_goal_verification(&session_id.to_string())
        .await
        .ok()
        .flatten()
        .filter(|v| v.passed)
        .map(|v| v.reason)
        .unwrap_or_else(|| "goal checklist complete".to_string());
    runtime
        .sessions()
        .append_message(
            &session_id.to_string(),
            memory::Message::system(format!("Goal complete · {reason}")),
        )
        .await;
}

/// The `oxagent.objective` metadata mirror write — the stable-brief injection
/// source. Every objective change goes through here so the mirror and the
/// row cannot disagree.
async fn write_objective_mirror(
    runtime: &OxAgentRuntime,
    session_id: &str,
    objective: Option<&str>,
) -> Result<()> {
    runtime
        .sessions()
        .update_metadata(&session_id.to_string(), |meta| {
            apply_objective(meta, objective);
            set_objective_locked(meta, objective.is_some());
        })
        .await
}

async fn ensure_session(runtime: &OxAgentRuntime, session_id: &str) -> Result<()> {
    if runtime
        .sessions()
        .metadata(&session_id.to_string())
        .await
        .is_none()
    {
        // Auto-create like the slash dispatch does, so a goal can be pinned
        // on a fresh session id through the same lazy path.
        runtime
            .sessions()
            .create(&session_id.to_string(), None, "goal")
            .await?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

/// Emit one goal wire event on the runtime bus (`goal.progress` /
/// `goal.status_changed` / `goal.completed` by kind).
pub fn emit_goal_event(
    runtime: &OxAgentRuntime,
    session_id: &str,
    goal: &SessionGoal,
    kind: &str,
    reason: Option<&str>,
    next_action: Option<&str>,
) {
    let _ = runtime.events().emit(shared::events::RuntimeEvent {
        sequence: 0,
        occurred_at: chrono::Utc::now(),
        session_id: Some(session_id.to_string()),
        run_id: goal.last_run_id.clone(),
        payload: shared::events::RuntimeEventPayload::GoalEvent(shared::events::GoalEvent {
            kind: kind.to_string(),
            session_id: session_id.to_string(),
            status: goal.status.as_str().to_string(),
            iteration: Some(goal.iteration),
            tokens_used: Some(goal.tokens_used),
            token_budget: goal.token_budget,
            reason: reason.map(str::to_string),
            next_action: next_action.map(str::to_string),
            blocked_by: None,
        }),
    });
}

/// Emit `goal.blocked` — the guard blocking an `active` goal's next
/// continuation changed (`blocked_by` is `None` when the next pass will fire).
/// Emitted only on a change, so a goal waiting on a live run explains itself
/// once instead of once per tick.
pub(crate) fn emit_blocked_event(
    runtime: &OxAgentRuntime,
    session_id: &str,
    goal: &SessionGoal,
    blocked_by: Option<&str>,
) {
    let _ = runtime.events().emit(shared::events::RuntimeEvent {
        sequence: 0,
        occurred_at: chrono::Utc::now(),
        session_id: Some(session_id.to_string()),
        run_id: goal.last_run_id.clone(),
        payload: shared::events::RuntimeEventPayload::GoalEvent(shared::events::GoalEvent {
            kind: "blocked".to_string(),
            session_id: session_id.to_string(),
            status: goal.status.as_str().to_string(),
            iteration: Some(goal.iteration),
            tokens_used: Some(goal.tokens_used),
            token_budget: goal.token_budget,
            reason: None,
            next_action: None,
            blocked_by: blocked_by.map(str::to_string),
        }),
    });
}

// ---------------------------------------------------------------------------
// Verification
// ---------------------------------------------------------------------------

/// Record a completion verdict: the row, the change-log event, and the
/// lifecycle consequence (passed → `complete`).
pub async fn record_verification(
    runtime: &OxAgentRuntime,
    session_id: &str,
    goal: &mut SessionGoal,
    run_id: Option<String>,
    source: GoalVerificationSource,
    verdict: &GoalVerificationVerdict,
) -> Result<SessionGoalVerification> {
    let verification = SessionGoalVerification {
        id: uuid::Uuid::new_v4().to_string(),
        session_id: session_id.to_string(),
        iteration: goal.iteration,
        run_id,
        passed: verdict.passed,
        reason: verdict.reason.clone(),
        next_action: verdict.next_action.clone(),
        source,
        created_at: chrono::Utc::now(),
    };
    runtime
        .store()
        .record_goal_verification(&verification)
        .await?;
    runtime
        .store()
        .record_goal_event(
            &session_id.to_string(),
            "verification",
            serde_json::json!({
                "passed": verdict.passed,
                "reason": verdict.reason,
                "next_action": verdict.next_action,
                "source": source.as_str(),
                "iteration": goal.iteration,
            }),
        )
        .await?;
    if verdict.passed {
        transition(
            runtime,
            session_id,
            goal,
            GoalStatus::Complete,
            &verdict.reason,
            None,
        )
        .await?;
    }
    Ok(verification)
}

/// Parse the verifier's strict JSON body. Anything unparsable, empty, or
/// non-JSON is `None` — an infrastructure failure, never a verdict.
pub(crate) fn parse_verdict(content: &str) -> Option<GoalVerificationVerdict> {
    let trimmed = content.trim();
    let body = strip_code_fence(trimmed);
    let parsed: GoalVerificationVerdict = serde_json::from_str(body).ok()?;
    Some(parsed).filter(|v| !v.reason.trim().is_empty())
}

fn strip_code_fence(text: &str) -> &str {
    let trimmed = text.trim();
    let Some(rest) = trimmed.strip_prefix("```") else {
        return trimmed;
    };
    let rest = rest.trim_start_matches(['j', 's', 'o', 'n']);
    let rest = rest.trim_start_matches(['\n', '\r']);
    let end = rest.rfind("```").unwrap_or(rest.len());
    rest[..end].trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_strict_verdict_json() {
        let verdict = parse_verdict(
            r#"{"passed": false, "reason": "suite never ran", "next_action": "run uv run pytest"}"#,
        )
        .expect("plain JSON parses");
        assert!(!verdict.passed);
        assert_eq!(verdict.next_action.as_deref(), Some("run uv run pytest"));
    }

    #[test]
    fn parses_fenced_verdict_json() {
        let fenced = "```json\n{\"passed\": true, \"reason\": \"all requirements met\"}\n```";
        let verdict = parse_verdict(fenced).expect("fenced JSON parses");
        assert!(verdict.passed);
        assert!(verdict.next_action.is_none());
    }

    #[test]
    fn prose_is_never_a_verdict() {
        assert!(parse_verdict("I think the goal is done honestly").is_none());
        assert!(parse_verdict("").is_none());
        assert!(parse_verdict("{\"passed\": true, \"reason\": \"\"}").is_none());
    }

    #[test]
    fn derive_goal_title_takes_the_first_line_and_strips_markup() {
        assert_eq!(
            derive_goal_title("Build the StarForge game loop\n\nWith milestones").as_deref(),
            Some("Build the StarForge game loop")
        );
        assert_eq!(
            derive_goal_title("# **Ship** the `parser` module").as_deref(),
            Some("Ship the parser module")
        );
        // Long objectives ellipsize to the 60-char label budget.
        let long = "a very long objective line that keeps going well past sixty characters";
        let derived = derive_goal_title(long).expect("non-empty line derives");
        assert!(derived.chars().count() <= 61, "{derived}");
        assert!(derived.ends_with('…'));
        // Degenerate objectives fail safe to None.
        assert_eq!(derive_goal_title(""), None);
        assert_eq!(derive_goal_title("\n\n   \n"), None);
        assert_eq!(
            derive_goal_title("```"),
            None,
            "markup-only lines yield None"
        );
    }
}
