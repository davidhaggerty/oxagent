//! Live child roster — the planner's own view of the children it launched.
//!
//! The gateway's activity sink already carries every child's tool milestones
//! (the operator's wave grid renders them). This module keeps a bounded
//! per-child copy for the *planner*: the exact first message the host composed
//! for the seat, the bounds it enforces on that seat, and the child's recent
//! activity. `swarm_status` reads it.
//!
//! Why host state rather than the planner's transcript: compaction rewrites the
//! transcript, so the spawn call's task body is gone exactly when the planner
//! most needs it (mid-wave, deciding whether to steer). A status report that
//! names each seat's message, clocks, and last activity is what makes a
//! mid-wave decision possible.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Instant;

use shared::activity::AgentActivity;
use shared::swarm::LiveChild;
use shared::text::compact;

/// How many recent activity lines one child keeps — enough to read the shape of
/// the work (orientation → edits → verification) without turning a status poll
/// into a transcript dump.
const ACTIVITY_LINES: usize = 12;

/// Longest single activity line kept. A tool summary is already bounded; this
/// bounds the composed line (`summary [tool]`) against a chatty one.
const ACTIVITY_LINE_CHARS: usize = 200;

/// Everything the orchestrator knows about a seat at launch time.
pub(crate) struct ChildStart<'a> {
    pub(crate) child_index: usize,
    pub(crate) wave_index: i64,
    pub(crate) specialist: &'a str,
    pub(crate) session_id: &'a str,
    pub(crate) task: &'a str,
    /// The exact first message the child receives (persona + task + budgets).
    pub(crate) task_message: &'a str,
    pub(crate) iteration_cap: Option<i64>,
    /// The seat's own wall-clock seconds when the host armed one. Delegated
    /// seats are unbounded by contract (the swarm scope clears the parent's
    /// watchdog), so this is `None` on every launch today; the roster carries it
    /// so the receipt states the real bound instead of assuming one.
    pub(crate) wall_clock_seconds: Option<u64>,
    /// The tier and seat shape this child resolved to at launch — the roster
    /// row reports it so a planner never has to re-derive the inheritance.
    pub(crate) resolved_access: shared::swarm::ResolvedSeatAccess,
}

/// One seat's live state. `started` is monotonic (`Instant`) so elapsed time is
/// immune to wall-clock adjustments; the shared [`LiveChild`] shape carries the
/// elapsed seconds, not the instant.
#[derive(Debug)]
struct ChildSeat {
    child_index: usize,
    wave_index: i64,
    specialist: String,
    session_id: Option<String>,
    status: String,
    task: String,
    task_message: String,
    iteration_cap: Option<i64>,
    /// The seat's own wall-clock seconds when the host armed one; `None` means
    /// unbounded, which is every delegated seat today.
    wall_clock_seconds: Option<u64>,
    resolved_access: shared::swarm::ResolvedSeatAccess,
    started: Instant,
    elapsed_at_finish: Option<u64>,
    activity: Vec<String>,
    tool_calls: usize,
}

impl ChildSeat {
    fn elapsed_seconds(&self) -> u64 {
        self.elapsed_at_finish
            .unwrap_or_else(|| self.started.elapsed().as_secs())
    }
}

/// Every seat this run launched, keyed by its 1-based child index. Shared across
/// the per-child orchestrator clones (one roster per launch), so a sibling's
/// activity is visible from any clone.
#[derive(Debug, Default)]
pub(crate) struct LiveRoster {
    children: Mutex<BTreeMap<usize, ChildSeat>>,
}

impl LiveRoster {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Register a seat, or refresh an existing one (a requeued attempt keeps its
    /// original start time and activity).
    pub(crate) fn start(&self, start: ChildStart<'_>) {
        let mut children = self.lock();
        let seat = children
            .entry(start.child_index)
            .or_insert_with(|| ChildSeat {
                child_index: start.child_index,
                wave_index: start.wave_index,
                specialist: start.specialist.to_string(),
                session_id: None,
                status: "running".to_string(),
                task: String::new(),
                task_message: String::new(),
                iteration_cap: None,
                wall_clock_seconds: None,
                resolved_access: start.resolved_access,
                started: Instant::now(),
                elapsed_at_finish: None,
                activity: Vec::new(),
                tool_calls: 0,
            });
        seat.wave_index = start.wave_index;
        seat.specialist = start.specialist.to_string();
        seat.session_id = Some(start.session_id.to_string());
        seat.status = "running".to_string();
        seat.task = start.task.to_string();
        seat.task_message = start.task_message.to_string();
        seat.iteration_cap = start.iteration_cap;
        seat.wall_clock_seconds = start.wall_clock_seconds;
        seat.resolved_access = start.resolved_access;
        seat.elapsed_at_finish = None;
    }

    /// Freeze a seat's terminal status and elapsed time. Unknown seats are
    /// ignored: a seat only reaches a terminal state through `start`.
    pub(crate) fn finish(&self, child_index: usize, status: &str) {
        let mut children = self.lock();
        if let Some(seat) = children.get_mut(&child_index) {
            seat.status = status.to_string();
            seat.elapsed_at_finish = Some(seat.started.elapsed().as_secs());
        }
    }

    /// Record one activity milestone for a child. Only milestones a planner can
    /// act on are kept: a tool call (by its host summary), a failed tool (by its
    /// error), and an approval the child is parked on. Token deltas and provider
    /// noise are dropped — the roster is a status view, not a transcript.
    pub(crate) fn note_activity(&self, child_index: usize, activity: &AgentActivity) {
        let Some((line, is_tool_call)) = activity_line(activity) else {
            return;
        };
        let mut children = self.lock();
        let Some(seat) = children.get_mut(&child_index) else {
            return;
        };
        if is_tool_call {
            seat.tool_calls += 1;
        }
        seat.activity.push(line);
        let excess = seat.activity.len().saturating_sub(ACTIVITY_LINES);
        if excess > 0 {
            seat.activity.drain(..excess);
        }
    }

    /// Every seat, ordered by child index.
    pub(crate) fn snapshot(&self) -> Vec<LiveChild> {
        self.lock()
            .values()
            .map(|seat| LiveChild {
                child_index: seat.child_index,
                wave_index: seat.wave_index,
                specialist: seat.specialist.clone(),
                session_id: seat.session_id.clone(),
                status: seat.status.clone(),
                task: seat.task.clone(),
                task_message: seat.task_message.clone(),
                iteration_cap: seat.iteration_cap,
                wall_clock_seconds: seat.wall_clock_seconds,
                resolved_access: seat.resolved_access,
                elapsed_seconds: seat.elapsed_seconds(),
                activity: seat.activity.clone(),
                tool_calls: seat.tool_calls,
                final_answer: None,
            })
            .collect()
    }

    /// A poisoned lock means a sibling panicked while recording — the roster is
    /// diagnostics, so take the lock's place instead of panicking a healthy run.
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<usize, ChildSeat>> {
        self.children
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// The roster line for one activity milestone, or `None` when the milestone is
/// not something a planner reads.
fn activity_line(activity: &AgentActivity) -> Option<(String, bool)> {
    match activity {
        AgentActivity::ToolStarted {
            tool_name, summary, ..
        } => Some((
            compact(&format!("{summary} [{tool_name}]"), ACTIVITY_LINE_CHARS),
            true,
        )),
        AgentActivity::ToolCompleted {
            tool_name,
            success: false,
            error,
            ..
        } => Some((
            compact(
                &format!(
                    "{tool_name} failed: {}",
                    error.as_deref().unwrap_or("no error text")
                ),
                ACTIVITY_LINE_CHARS,
            ),
            false,
        )),
        AgentActivity::ApprovalRequested {
            tool_name, preview, ..
        } => Some((
            compact(
                &format!("waiting on approval: {tool_name} — {preview}"),
                ACTIVITY_LINE_CHARS,
            ),
            false,
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(index: usize) -> ChildStart<'static> {
        ChildStart {
            child_index: index,
            wave_index: 1,
            specialist: "grug-a",
            session_id: "session-1",
            task: "fix the parser",
            task_message: "You are a worker.\n\nfix the parser",
            iteration_cap: Some(40),
            wall_clock_seconds: None,
            resolved_access: shared::swarm::ResolvedSeatAccess::workspace_write(),
        }
    }

    fn tool_started(name: &str, summary: &str) -> AgentActivity {
        AgentActivity::ToolStarted {
            tool_call_id: "call-1".to_string(),
            tool_name: name.to_string(),
            summary: summary.to_string(),
            arguments_json: None,
        }
    }

    #[test]
    fn a_started_seat_reports_its_task_message_and_enforced_bounds() {
        let roster = LiveRoster::new();
        roster.start(start(2));

        let children = roster.snapshot();
        assert_eq!(children.len(), 1);
        let child = &children[0];
        assert_eq!(child.child_index, 2);
        assert_eq!(child.status, "running");
        assert_eq!(child.session_id.as_deref(), Some("session-1"));
        // The composed message — not just the task body — is what the planner
        // must be able to re-read after compaction.
        assert_eq!(child.task_message, "You are a worker.\n\nfix the parser");
        assert_eq!(child.iteration_cap, Some(40));
        assert_eq!(
            child.resolved_access.tier,
            shared::swarm::SwarmTaskAccess::WorkspaceWrite
        );
    }

    #[test]
    fn activity_keeps_tool_calls_and_failures_but_drops_provider_noise() {
        let roster = LiveRoster::new();
        roster.start(start(1));
        roster.note_activity(1, &tool_started("read", "Reading src/lib.rs"));
        roster.note_activity(
            1,
            &AgentActivity::ContentDelta {
                delta: "tokens".to_string(),
                accumulated: "more tokens".to_string(),
                accumulated_truncated: false,
                delta_only: false,
            },
        );
        roster.note_activity(
            1,
            &AgentActivity::ToolCompleted {
                tool_call_id: "call-1".to_string(),
                tool_name: "process_exec".to_string(),
                summary: "cargo test".to_string(),
                success: false,
                duration_ms: 10,
                arguments_json: None,
                error: Some("exited 101".to_string()),
                output_preview: None,
                exit_code: Some(101),
            },
        );

        let children = roster.snapshot();
        assert_eq!(
            children[0].activity,
            vec![
                "Reading src/lib.rs [read]".to_string(),
                "process_exec failed: exited 101".to_string(),
            ]
        );
        assert_eq!(children[0].tool_calls, 1);
    }

    #[test]
    fn activity_is_bounded_to_the_most_recent_lines() {
        let roster = LiveRoster::new();
        roster.start(start(1));
        for step in 0..(ACTIVITY_LINES + 5) {
            roster.note_activity(1, &tool_started("read", &format!("step {step}")));
        }
        let children = roster.snapshot();
        assert_eq!(children[0].activity.len(), ACTIVITY_LINES);
        assert_eq!(
            children[0].activity.last().cloned(),
            Some(format!("step {} [read]", ACTIVITY_LINES + 4))
        );
        assert_eq!(children[0].tool_calls, ACTIVITY_LINES + 5);
    }

    #[test]
    fn finishing_freezes_the_status_and_keeps_the_entry_readable() {
        let roster = LiveRoster::new();
        roster.start(start(1));
        roster.finish(1, "completed");

        let children = roster.snapshot();
        assert_eq!(children[0].status, "completed");
        // A finished seat keeps its task text: the planner may still need to
        // quote what it asked for when it reports to the operator.
        assert_eq!(children[0].task, "fix the parser");
    }

    #[test]
    fn a_seat_carries_the_clock_the_host_armed_and_none_when_unarmed() {
        // The receipt's clock word is roster data, not a rendered constant: a
        // delegated seat ships unbounded today, and a bounded one must say
        // what bound it rather than inheriting the fixture's default.
        let roster = LiveRoster::new();
        roster.start(start(1));
        let mut bounded = start(2);
        bounded.wall_clock_seconds = Some(900);
        roster.start(bounded);

        let children = roster.snapshot();
        assert_eq!(children[0].wall_clock_seconds, None);
        assert_eq!(children[1].wall_clock_seconds, Some(900));
    }

    #[test]
    fn a_requeued_attempt_keeps_the_original_start_time() {
        let roster = LiveRoster::new();
        roster.start(start(1));
        roster.note_activity(1, &tool_started("read", "Reading a.rs"));
        roster.finish(1, "failed");
        roster.start(start(1));

        let children = roster.snapshot();
        assert_eq!(children[0].status, "running");
        assert_eq!(
            children[0].activity,
            vec!["Reading a.rs [read]".to_string()]
        );
    }
}
