//! `swarm_spawn` — the single tool a Big Brain calls to fan out independent
//! tasks to small-Brain (Grug) children.
//!
//! The tool reads `ctx.orchestrator` and returns a clear error when it is
//! `None` (swarm not wired for this run). Profile assignment, wave numbering,
//! and worker-slot enforcement are host-owned — the model never invents
//! profile ids or wave indexes. The tool result is a **compact summary** of
//! each child (status, final answer, changed files, artifact id, token totals,
//! tool-name/count breakdown) — NOT the full per-step trajectory, which would
//! blow the parent's context across waves. Full detail lives in each child's
//! flight receipt. See [`summarize_for_big_brain`].

use async_trait::async_trait;
use serde::Deserialize;
use shared::error::{Error, Result};
use shared::swarm::{
    GrubRunResult, GrubRunStatus, SwarmSpawnRequest, SwarmSpawnTask, SwarmTaskAccess,
};
use shared::types::ToolResult;
use tools::{invalid_params, Tool, ToolContext, ToolSchema};

/// Argument payload for `swarm_spawn`. The Big Brain model fills this in per
/// its schema; we deserialize it back out before calling the orchestrator.
///
/// Two input forms, exactly one per call: the explicit `tasks` list, or the
/// homogeneous batch (`prompt_template` + `items`) where the harness expands
/// each item into the template — so N short items ride the planner
/// transcript instead of N full task bodies re-billing every turn.
#[derive(Debug, Deserialize)]
struct SwarmSpawnArgs {
    base_ref: Option<String>,
    #[serde(default)]
    tasks: Vec<SwarmSpawnTask>,
    #[serde(default)]
    prompt_template: Option<String>,
    #[serde(default)]
    items: Vec<String>,
    /// Access for every child of this call that does not name its own tier on
    /// its task — the batch form's shorthand AND the explicit list's default.
    /// Omitted inherits the session's tier, exactly like an omitted per-task
    /// access.
    #[serde(default)]
    access: Option<SwarmTaskAccess>,
    /// Interrupted child session ids to resume instead of spawning fresh
    /// children (F-SWARM-03). Validated before anything spawns; counts
    /// against the same worker slots. May be combined with `tasks`.
    #[serde(default)]
    resume: Vec<String>,
    #[serde(default = "default_wave_index")]
    wave_index: i64,
    /// F-SWARM-13: launch detached — the call returns the wave's seat
    /// manifest immediately and the results arrive as system notes at later
    /// iteration boundaries. Defaults to `true`: a planner that blocks inside
    /// the launch call cannot plan, cannot delegate again, and cannot react to
    /// the first child that fails. `false` is the explicit synchronous wave,
    /// for the case where the next step depends on this wave's results.
    #[serde(default = "default_true")]
    background: bool,
}

/// Default for the detach flag: a wave launches detached unless the planner
/// explicitly asks for a blocking one.
fn default_true() -> bool {
    true
}

fn default_wave_index() -> i64 {
    1
}

/// The batch template's substitution marker.
const TEMPLATE_MARKER: &str = "{{item}}";

/// Expand the homogeneous batch form into explicit tasks, or return `None`
/// when the call used the explicit list. Errors name the misuse: the marker
/// is missing, an item is empty, or both forms arrived in one call.
fn expand_template_batch(args: &SwarmSpawnArgs) -> Result<Option<Vec<SwarmSpawnTask>>> {
    // Blank is absent: models routinely pad an unused optional string field
    // with `""`, and the explicit `tasks` form must not fail over that.
    let template = args
        .prompt_template
        .as_deref()
        .map(str::trim)
        .filter(|template| !template.is_empty());
    match (template, args.items.is_empty()) {
        (Some(t), false) => {
            if !t.contains(TEMPLATE_MARKER) {
                return Err(Error::Tool(format!(
                    "swarm_spawn: prompt_template must contain {TEMPLATE_MARKER} — \
                     that is where each item is substituted"
                )));
            }
            if args.items.iter().any(|item| item.trim().is_empty()) {
                return Err(Error::Tool(
                    "swarm_spawn: batch items must be non-empty".to_string(),
                ));
            }
            let tasks = args
                .items
                .iter()
                .map(|item| SwarmSpawnTask {
                    task: t.replace(TEMPLATE_MARKER, item.trim()),
                    access: args.access,
                })
                .collect();
            Ok(Some(tasks))
        }
        (Some(_), true) => Err(Error::Tool(
            "swarm_spawn: prompt_template without items — add the items array, \
             or use the explicit tasks form"
                .to_string(),
        )),
        (None, true) => Ok(None),
        (None, false) => Err(Error::Tool(
            "swarm_spawn: items without prompt_template — the batch form needs \
             a template containing {{item}}"
                .to_string(),
        )),
    }
}

/// Validate one task's body against `cap` (the orchestrator's resolved
/// `[swarm] max_task_chars`). Split out pure so the contract is unit-testable
/// without an orchestrator.
fn validate_task_text(task: &str, cap: usize) -> Result<()> {
    if task.chars().count() > cap {
        return Err(Error::Tool(format!(
            "swarm_spawn: a task body is {} chars; the cap is {cap} \
             ([swarm] max_task_chars). Split the task — one focused unit per child.",
            task.chars().count()
        )));
    }
    Ok(())
}

/// Whitespace-collapsed form of a task body — the dedup key for
/// [`validate_no_duplicate_tasks`], so a re-emitted body that differs only in
/// line wrapping is still caught.
fn task_dedup_key(task: &str) -> String {
    task.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Reject two identical task bodies in one wave before anything spawns. Two
/// children with the same contract duplicate the work across two worktrees,
/// and their applies collide; a duplicate is a planner mistake, not intent.
/// Split out pure so the contract is unit-testable without an orchestrator.
fn validate_no_duplicate_tasks(tasks: &[SwarmSpawnTask]) -> Result<()> {
    let mut seen = std::collections::HashSet::new();
    for task in tasks {
        if !seen.insert(task_dedup_key(&task.task)) {
            let preview: String = task.task.chars().take(80).collect();
            return Err(Error::Tool(format!(
                "swarm_spawn: two tasks have the same body (\"{preview}\"). Each child \
                 gets its own worktree and budget — give every task a distinct contract, \
                 or merge them into one child's task."
            )));
        }
    }
    Ok(())
}

/// `swarm_spawn` — fan out independent tasks to Small Brain specialists. The
/// host assigns profiles round-robin, enforces the worker-slot limit, and
/// assigns wave/child indexes. More tasks than slots is a clear error.
#[derive(Debug, Default)]
pub struct SwarmSpawnTool;

#[async_trait]
impl Tool for SwarmSpawnTool {
    fn name(&self) -> &str {
        "swarm_spawn"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            include_str!("../../../prompts/swarm-spawn-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "tasks": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "task": {
                                    "type": "string",
                                    "description": "Contract, not transcript: goal, interfaces siblings depend on (paths, export names, shared config keys), verification ('done when'), hard constraints. Do not dictate implementation."
                                },
                                "access": {
                                    "type": "string",
                                    "enum": ["workspace_write", "read_only"],
                                    "description": "Omit to inherit the session tier: read-only, or the session's full sandbox in an isolated worktree. Never the real tree."
                                }
                            },
                            "required": ["task"]
                        },
                    },
                    "prompt_template": {
                        "type": "string",
                        "description": "Homogeneous batch form: one contract template containing {{item}}, expanded once per entry of items. Cheaper than N full task bodies when the tasks differ only in their subject. Exactly one of tasks / prompt_template+items per call."
                    },
                    "items": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Subjects substituted into prompt_template's {{item}} marker, one child per item."
                    },
                    "access": {
                        "type": "string",
                        "enum": ["workspace_write", "read_only"],
                        "description": "Access for every child of this call that does not name its own tier on its task (omit to inherit the session tier)."
                    },
                    "base_ref": {
                        "type": "string",
                        "description": "Git ref for fresh seats. Omit to use local checkout HEAD."
                    },
                    "resume": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Interrupted child session ids to resume instead of spawning fresh children. Each id is validated (exists, is a child of this swarm's session, not already running); a resumed child continues its own conversation on its prior worktree when it still exists. Counts against the same worker slots; may be combined with tasks."
                    },
                    "wave_index": {
                        "type": "integer"
                    },
                    "background": {
                        "type": "boolean",
                        "default": true,
                        "description": "Defaults to true: the wave launches detached — the call returns the child manifest immediately and each child's result arrives as a system note when it finishes, so you keep working (plan the next wave, draft the synthesis) while it runs. Pass false only when your very next step needs this wave's results: a blocking wave leaves the turn inside the call until every child finishes. Blocking waits have no separate deadline; each child still has its own execution deadline. Background children keep running even if the parent stops waiting."
                    }
                }
            }),
        )
        .with_short_description("Delegate tasks to small-brain children on isolated worktrees.")
    }

    fn is_mutation(&self) -> bool {
        // The child may mutate its isolated worktree, but the tool call itself
        // does not touch the Big Brain's workspace.
        false
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let orchestrator = ctx.orchestrator.as_ref().ok_or_else(|| {
            Error::Tool(
                "swarm_spawn is not available: this run was not launched with Grug Swarm. \
                 Start the session via the swarm launch path to enable delegation."
                    .to_string(),
            )
        })?;
        let mut args: SwarmSpawnArgs =
            serde_json::from_value(params).map_err(|e| invalid_params("swarm_spawn", &e))?;
        if let Some(expanded) = expand_template_batch(&args)? {
            if args.tasks.is_empty() {
                args.tasks = expanded;
            } else {
                return Err(Error::Tool(
                    "swarm_spawn: pass either tasks or the prompt_template + items                      batch form — not both in one call"
                        .to_string(),
                ));
            }
        }
        // A top-level `access` is the batch form's shorthand, but a planner
        // that passes it beside an explicit `tasks` list means the same
        // thing: every task that did not name its own tier takes it. Dropping
        // it handed the wave the session's tier instead — asked for
        // `workspace_write`, got `full_access` (2027-01-01).
        if let Some(access) = args.access {
            for task in &mut args.tasks {
                if task.access.is_none() {
                    task.access = Some(access);
                }
            }
        }
        // A wave is fresh tasks, resumes, or both — but never empty.
        if args.tasks.is_empty() && args.resume.is_empty() {
            return Err(Error::Tool(
                "swarm_spawn: pass a non-empty 'tasks' array, a non-empty 'resume' array, \
                 or both"
                    .to_string(),
            ));
        }
        for task in &args.tasks {
            validate_task_text(&task.task, orchestrator.max_task_chars())?;
        }
        validate_no_duplicate_tasks(&args.tasks)?;
        // A resume id listed twice would resume one child twice in one wave.
        let mut seen_resume = std::collections::HashSet::new();
        for id in &args.resume {
            if !seen_resume.insert(id.as_str()) {
                return Err(Error::Tool(format!(
                    "swarm_spawn: resume lists '{id}' twice — each interrupted child \
                     resumes once"
                )));
            }
        }
        let run_ctx = orchestrator.run_context();
        // Worker-slot enforcement: more tasks + resumes than slots is a clear
        // error, never silent truncation.
        let wave_size = args.tasks.len() + args.resume.len();
        if wave_size > run_ctx.worker_count {
            return Err(Error::Tool(format!(
                "swarm_spawn: {wave_size} task(s)/resume(s) requested but this wave has \
                 only {} worker slot(s). Send at most {} task(s)/resume(s) per wave and \
                 put the remaining work in another wave with a higher wave_index.",
                run_ctx.worker_count, run_ctx.worker_count
            )));
        }
        let request = SwarmSpawnRequest {
            base_ref: args.base_ref,
            tasks: args.tasks,
            resume: args.resume,
            wave_index: args.wave_index,
            background: args.background,
        };
        match orchestrator.swarm_spawn(request).await? {
            shared::swarm::SwarmSpawnOutcome::Completed { results } => {
                // Summarize the wave for the Big Brain instead of serializing
                // the full `Vec<GrubRunResult>`. The full per-step trajectory
                // (every tool call + result body) blows the parent's context
                // window across waves; the summary carries status, final
                // answer, changed files, artifact id, token totals, and a
                // tool-name/count breakdown — everything needed to
                // integrate/compare/apply. Full detail lives in each child's
                // flight receipt + the `swarm_children` table. Wave ≥ 2
                // renders the compact tier (the planner's context already
                // carries wave 1's full reports).
                let wave_index = usize::try_from(args.wave_index.max(0)).unwrap_or(1).max(1);
                let output = format!(
                    "{}\n{}{}",
                    launch_banner(wave_index, results.len(), "blocking"),
                    slot_capacity_line(run_ctx.worker_count),
                    crate::summarize_for_big_brain(&results, wave_index)
                );
                let error = results.iter().find_map(result_error);
                Ok(ToolResult {
                    tool_name: self.name().to_string(),
                    output,
                    error,
                    data: None,
                })
            }
            shared::swarm::SwarmSpawnOutcome::Launched { children } => {
                let mut output = format!(
                    "{}\n{}Their results arrive automatically as system notes. Keep working or \
                     yield without a tool call for a bounded wait. No polling needed.\n",
                    launch_banner(
                        usize::try_from(args.wave_index.max(0)).unwrap_or(1).max(1),
                        children.len(),
                        "detached"
                    ),
                    slot_capacity_line(run_ctx.worker_count)
                );
                for child in &children {
                    output.push_str(&format!(
                        "- child {} [{}] access={}: {}\n",
                        child.child_index,
                        child.specialist,
                        child.resolved_access.label(),
                        child.task_preview
                    ));
                }
                Ok(ToolResult {
                    tool_name: self.name().to_string(),
                    output,
                    error: None,
                    data: None,
                })
            }
        }
    }
}

/// The transcript line that opens every delegation: the operator watching a
/// run should read that a Small Brain swarm launched, not infer it from a
/// tool row — and the planner gets the wave's shape in its own context.
fn launch_banner(wave_index: usize, children: usize, mode: &str) -> String {
    format!(
        "Big Brain launching a Small Brain swarm — {children} child(ren), wave \
         {wave_index} ({mode})."
    )
}

/// The wave's seat budget, stated in every spawn result so the planner plans
/// the next wave against the real per-wave cap instead of learning it from a
/// rejected call.
fn slot_capacity_line(slots: usize) -> String {
    format!("Wave capacity: {slots} worker slot(s) — at most {slots} task(s)/resume(s) per wave.\n")
}

fn result_error(result: &GrubRunResult) -> Option<String> {
    result.error.clone().or_else(|| match &result.status {
        GrubRunStatus::Completed => None,
        GrubRunStatus::MaxIterations => Some(format!(
            "Small Brain '{}' exhausted its iteration budget",
            result.specialist
        )),
        GrubRunStatus::Cancelled => {
            Some(format!("Small Brain '{}' was cancelled", result.specialist))
        }
        GrubRunStatus::Failed => Some(format!("Small Brain '{}' failed", result.specialist)),
    })
}

/// Inspect the detached wave on demand. A timed inspection waits on the
/// same stream as the final-answer gate. Both consume what they deliver,
/// so a report never repeats at the next iteration boundary.
#[derive(Debug, Default)]
pub struct SwarmStatusTool;

#[derive(Debug, Deserialize)]
struct SwarmStatusArgs {
    /// How long to wait for a child to report, in seconds. `0` (the default)
    /// reports immediately.
    #[serde(default)]
    wait_seconds: u64,
    /// Deep-read one child instead of listing the roster.
    #[serde(default)]
    child_index: Option<usize>,
}

const STATUS_WAIT_CAP_SECONDS: u64 = 600;

#[async_trait]
impl Tool for SwarmStatusTool {
    fn name(&self) -> &str {
        "swarm_status"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            include_str!("../../../prompts/swarm-status-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "wait_seconds": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 600,
                        "default": 0,
                        "description": "Block up to this many seconds for a child to report, returning as soon as one does or the wave empties. 0 reports what is known right now."
                    },
                    "child_index": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Deep-read ONE child: the complete first message it was sent (worker persona, task, budgets), the wall clock and iteration cap the host enforces, and its recent activity. Omit to list every child this run launched."
                    }
                }
            }),
        )
        .with_short_description(
            "Inspect the roster or one child. Consumes fresh updates. No polling needed: \
             results arrive automatically at boundaries.",
        )
    }

    fn is_mutation(&self) -> bool {
        false
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let orchestrator = ctx.orchestrator.as_ref().ok_or_else(|| {
            Error::Tool(
                "swarm_status is not available: this run was not launched with Grug Swarm."
                    .to_string(),
            )
        })?;
        let args: SwarmStatusArgs =
            serde_json::from_value(params).map_err(|e| invalid_params("swarm_status", &e))?;
        let requested = args.wait_seconds.min(STATUS_WAIT_CAP_SECONDS);
        let started = std::time::Instant::now();
        let updates = if requested == 0 {
            orchestrator.drain_background_updates()
        } else {
            tokio::time::timeout(
                std::time::Duration::from_secs(requested),
                orchestrator.wait_background_updates(),
            )
            .await
            .unwrap_or_else(|_| orchestrator.drain_background_updates())
        };
        let in_flight = orchestrator.background_in_flight();
        let live_children = orchestrator.live_children();
        let adopted = orchestrator.adopted_children().await;
        let slots = orchestrator.run_context().worker_count;
        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output: format!(
                "Worker slots: {slots} — a wave carries at most {slots} task(s)/resume(s).\n{}",
                render_status(
                    in_flight,
                    &updates,
                    &live_children,
                    &adopted,
                    args.child_index,
                    started.elapsed(),
                    requested,
                )
            ),
            error: None,
            data: None,
        })
    }
}

/// `swarm_steer` — the planner reaching into its running children: a steer
/// note on the wave board (they read unread notes at every boundary), or a
/// stop for one child / the whole wave.
///
/// Both halves are deliberately narrow. The note rides the board the children
/// already poll, so a correction lands without restarting anyone; the stop
/// cancels one child run's own token, so a wrong contract does not cost the
/// wave. Neither is a mutation of the workspace — the child worktrees are the
/// child's own.
#[derive(Debug, Default)]
pub struct SwarmSteerTool;

#[derive(Debug, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
enum SteerAction {
    #[default]
    Note,
    Stop,
}

#[derive(Debug, Deserialize)]
struct SwarmSteerArgs {
    #[serde(default)]
    action: SteerAction,
    /// 1-based child index (the `swarm_spawn` manifest / digest index). Omit
    /// to broadcast the note, or to stop every live child.
    #[serde(default)]
    child_index: Option<usize>,
    #[serde(default)]
    message: Option<String>,
}

#[async_trait]
impl Tool for SwarmSteerTool {
    fn name(&self) -> &str {
        "swarm_steer"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            include_str!("../../../prompts/swarm-steer-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["note", "stop"],
                        "default": "note",
                        "description": "note: post a planner steer onto the wave board (children read it at their next boundary). stop: cancel the child at child_index, or every live child when it is omitted."
                    },
                    "child_index": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "1-based child index from the swarm_spawn manifest or a child digest. Omit to broadcast the note / stop the whole wave."
                    },
                    "message": {
                        "type": "string",
                        "description": "note only: the instruction, addressed to the target when it is one child (\"@child 2: ...\")."
                    }
                }
            }),
        )
        .with_short_description(
            "Steer or stop running Small Brain children: a wave-board note, or a cancel.",
        )
    }

    fn is_mutation(&self) -> bool {
        false
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let orchestrator = ctx.orchestrator.as_ref().ok_or_else(|| {
            Error::Tool(
                "swarm_steer is not available: this run was not launched with Grug Swarm."
                    .to_string(),
            )
        })?;
        let args: SwarmSteerArgs =
            serde_json::from_value(params).map_err(|e| invalid_params("swarm_steer", &e))?;
        if args.child_index == Some(0) {
            return Err(Error::Tool(
                "swarm_steer: 'child_index' is 1-based — pass the index a swarm_spawn manifest \
                 or a child digest showed, or omit it to reach the whole wave."
                    .to_string(),
            ));
        }
        let target = match args.child_index {
            Some(index) => format!("child {index}"),
            None => "the whole wave".to_string(),
        };
        match args.action {
            SteerAction::Note => {
                let message = args
                    .message
                    .as_deref()
                    .map(str::trim)
                    .filter(|message| !message.is_empty())
                    .ok_or_else(|| {
                        Error::Tool(
                            "swarm_steer: action \"note\" needs a message — say what to change. \
                             To stop a child instead, pass action: \"stop\"."
                                .to_string(),
                        )
                    })?;
                let outcome = orchestrator.steer_children(args.child_index, message).await;
                // A refusal is not an absent wave: the board is alive and the
                // note broke a board cap (a planner steer carrying whole task
                // briefs routinely outgrows the character cap). Reporting
                // "no live board" here read as a dead wave and cost a live
                // wave of six children (2027-01-01).
                if outcome.landed == 0 && !outcome.rejections.is_empty() {
                    return Err(Error::Tool(format!(
                        "swarm_steer: the live wave board refused the note — {}. The wave \
                         is running: a note is capped at {} characters, so post the short \
                         version and point the children at a file for the detail (a \
                         rejected note is no reason to stop the wave).",
                        outcome.rejections.join("; "),
                        crate::channel::MAX_NOTE_CHARS,
                    )));
                }
                let output = if outcome.landed == 0 {
                    "No live wave board accepted the steer — the wave has finished, or this \
                     run never bound a board. A finished child is redirected by resuming it \
                     (`swarm_spawn { resume: [...] }`), not by a note."
                        .to_string()
                } else if outcome.rejections.is_empty() {
                    format!(
                        "Steer posted to {} live wave board(s) as the planner, for \
                         {target}. Children read unread notes at their next iteration \
                         boundary; the board is broadcast, so siblings see it too — keep the \
                         `@child N:` prefix when the instruction is for one worker.",
                        outcome.landed
                    )
                } else {
                    format!(
                        "Steer posted to {} live wave board(s) as the planner, for \
                         {target}. {} board(s) refused it: {}. Children read unread notes \
                         at their next iteration boundary; the board is broadcast, so \
                         siblings see it too — keep the `@child N:` prefix when the \
                         instruction is for one worker.",
                        outcome.landed,
                        outcome.rejections.len(),
                        outcome.rejections.join("; ")
                    )
                };
                Ok(ToolResult {
                    tool_name: self.name().to_string(),
                    output,
                    error: None,
                    data: None,
                })
            }
            SteerAction::Stop => {
                if args
                    .message
                    .as_deref()
                    .is_some_and(|message| !message.trim().is_empty())
                {
                    return Err(Error::Tool(
                        "swarm_steer: action \"stop\" takes no message — a stopped child is \
                         not listening. Use action: \"note\" to correct a child you want to \
                         keep running."
                            .to_string(),
                    ));
                }
                let cancelled = orchestrator.cancel_children(args.child_index);
                let output = if cancelled == 0 {
                    format!(
                        "No live child to stop ({target} is not running — it may have \
                         finished a moment ago). Call swarm_status to see what is in flight."
                    )
                } else {
                    format!(
                        "Stopped {cancelled} child run(s) — {target}. A cancelled child keeps \
                         the work in its own worktree, ends as `cancelled`, and its session id \
                         is its `resume` handle; the wave reports it like any terminal child."
                    )
                };
                Ok(ToolResult {
                    tool_name: self.name().to_string(),
                    output,
                    error: None,
                    data: None,
                })
            }
        }
    }
}

/// The status tool's plain-text report: how many children are live, the seat
/// roster (each child's status, clocks, and last activity — or, for one
/// requested child, the complete task message it was sent), what finished
/// children digested to, and what to do next when nothing has reported.
fn render_status(
    in_flight: usize,
    updates: &[shared::swarm::BackgroundUpdate],
    roster: &[shared::swarm::LiveChild],
    adopted: &[shared::swarm::LiveChild],
    inspected: Option<usize>,
    waited: std::time::Duration,
    requested: u64,
) -> String {
    let mut output = match in_flight {
        0 => "No background children are running.\n".to_string(),
        count => format!("{count} background child(ren) still running.\n"),
    };
    if requested > 0 {
        let reason = if in_flight == 0 || !updates.is_empty() {
            "returned as soon as something reported"
        } else {
            "the full wait; nothing reported"
        };
        output.push_str(&format!("Waited {}s ({reason}).\n", waited.as_secs()));
    }
    match inspected {
        Some(index) => output.push_str(&render_inspected_child(index, roster)),
        None => {
            output.push_str(&render_roster(roster));
            output.push_str(&render_adopted(adopted));
        }
    }
    for update in updates {
        match update {
            shared::swarm::BackgroundUpdate::Started {
                child_index,
                specialist,
                session_id,
            } => output.push_str(&format!(
                "· child {child_index} ({specialist}) started — session {session_id} \
                 (its `resume` handle)\n"
            )),
            shared::swarm::BackgroundUpdate::Finished { result } => {
                output.push('\n');
                output.push_str(&shared::swarm_digest::summarize_background_child(result));
                output.push('\n');
            }
        }
    }
    if updates.is_empty() && in_flight > 0 {
        output.push_str(
            "Nothing has reported yet. Keep working or yield without a tool call; \
             the host waits for results within the remaining budget. No polling needed.\n",
        );
    }
    if !updates.is_empty() {
        output.push_str(
            "\nThis call consumed the updates it returned — they will not repeat as system \
             notes.\n",
        );
    }
    output
}

/// Children from an earlier planner turn on this session that still matter to
/// the reading planner — the adoption block. They are not this run's seats
/// (their indexes belong to the turn that spawned them), so they get their own
/// block instead of joining the roster: a planner that begins after its
/// predecessor died must see the wave still working rather than an empty board
/// it would respawn from zero, and must see the results that landed after it
/// began rather than losing them to the operator's board.
fn render_adopted(adopted: &[shared::swarm::LiveChild]) -> String {
    if adopted.is_empty() {
        return String::new();
    }
    let (running, finished): (Vec<_>, Vec<_>) =
        adopted.iter().partition(|child| child.status == "running");
    let mut output = String::new();
    if !running.is_empty() {
        output.push_str(&format!(
            "\nStill running from an earlier planner turn on this session ({}):\n",
            running.len()
        ));
        for child in &running {
            output.push_str(&format!(
                "· child {} from that turn ({}) · {} tool call(s) · task: {}\n    session {}\n",
                child.child_index,
                child.specialist,
                child.tool_calls,
                shared::text::compact(&child.task, 90),
                child
                    .session_id
                    .as_deref()
                    .map(short_session_id)
                    .unwrap_or_else(|| "unknown".to_string()),
            ));
        }
        output.push_str("That work is live — do not respawn it. Poll again to watch it finish.\n");
    }
    if !finished.is_empty() {
        output.push_str(&format!(
            "\nFinished on an earlier planner turn, after this turn began ({}):\n",
            finished.len()
        ));
        for child in &finished {
            output.push_str(&format!(
                "· child {} from that turn ({}) ended `{}` · task: {}\n    session {}\n",
                child.child_index,
                child.specialist,
                child.status,
                shared::text::compact(&child.task, 90),
                child
                    .session_id
                    .as_deref()
                    .map(short_session_id)
                    .unwrap_or_else(|| "unknown".to_string()),
            ));
            if let Some(answer) = &child.final_answer {
                output.push_str(&format!(
                    "    final answer: {}\n",
                    shared::text::compact(answer, ADOPTED_ANSWER_RENDER_CHARS)
                ));
            }
        }
        output.push_str(
            "Those results are yours to report or act on; resume one (`swarm_spawn { resume: \
             [<session id>] }`) only if there is more work on it.\n",
        );
    }
    output
}

/// Cap on the inherited answer a status line renders (the seat's own flight
/// receipt keeps the full text).
const ADOPTED_ANSWER_RENDER_CHARS: usize = 600;

/// One line per launched seat: status, clocks, work rate, and the last thing it
/// did. Cheap enough to call every boundary; `child_index` is the deep read.
fn render_roster(roster: &[shared::swarm::LiveChild]) -> String {
    if roster.is_empty() {
        return String::new();
    }
    let mut output = format!("\nChildren this run launched ({}):\n", roster.len());
    for child in roster {
        let session = child
            .session_id
            .as_deref()
            .map(short_session_id)
            .unwrap_or_else(|| "no session yet".to_string());
        output.push_str(&format!(
            "· child {} ({}) {} {} · clock: {} · {} tool call(s) · access: {} · task: {}\n",
            child.child_index,
            child.specialist,
            child.status,
            human_duration(child.elapsed_seconds),
            wall_clock_label(child.wall_clock_seconds),
            child.tool_calls,
            child.resolved_access.label(),
            shared::text::compact(&child.task, 70),
        ));
        match child.activity.last() {
            Some(last) => output.push_str(&format!("    session {session} · last: {last}\n")),
            None => output.push_str(&format!("    session {session} · no activity yet\n")),
        }
    }
    output.push_str(
        "For one child's complete first message as sent — persona, task, and every budget the \
         host enforces — call swarm_status with that child_index.\n",
    );
    output
}

/// Deep read of one seat: the exact first message the child received (the only
/// surviving copy once the planner's transcript is compacted), the bounds the
/// host enforces on it, and its recent milestones.
fn render_inspected_child(index: usize, roster: &[shared::swarm::LiveChild]) -> String {
    if index == 0 {
        return "swarm_status: 'child_index' is 1-based — pass the index the spawn manifest or a \
                child digest showed.\n"
            .to_string();
    }
    let Some(child) = roster.iter().find(|child| child.child_index == index) else {
        let known = roster
            .iter()
            .map(|child| child.child_index.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        return if known.is_empty() {
            format!("No child {index}: this run has not launched any children.\n")
        } else {
            format!("No child {index} in this run's roster (launched: {known}).\n")
        };
    };
    let cap = match child.iteration_cap {
        Some(cap) if cap > 0 => format!("{cap} iterations"),
        _ => "the profile's own default".to_string(),
    };
    let mut output = format!(
        "\nchild {} ({}) — {} {}\nsession: {}\nwave: {} · wall-clock limit: {} · iteration cap: {cap} \
         · {} tool call(s) so far · access: {}\n",
        child.child_index,
        child.specialist,
        child.status,
        human_duration(child.elapsed_seconds),
        child.session_id.as_deref().unwrap_or("not created yet"),
        child.wave_index,
        wall_clock_label(child.wall_clock_seconds),
        child.tool_calls,
        child.resolved_access.label(),
    );
    output.push_str(match child.wall_clock_seconds {
        Some(_) => "the clock above is this seat's own: the host fails it when the limit passes.\n",
        None => {
            "no clock bounds this seat: a delegated seat never inherits the parent's \
             `agent.loop.max_turn_seconds` watchdog. Only the parent turn that awaits this \
             launch carries that bound, and the seat's own limits are its iteration cap and \
             an explicit stop.\n"
        }
    });
    let task_chars = child.task_message.chars().count();
    output.push_str(&format!(
        "first message sent to this child ({task_chars} chars — worker persona, the task, and its \
         budgets):\n--- begin task message ---\n{}\n--- end task message ---\n",
        shared::text::ellipsize(&child.task_message, INSPECTED_TASK_MESSAGE_CAP),
    ));
    if child.activity.is_empty() {
        output.push_str(
            "activity: none recorded yet (the child has not issued a tool call since the roster \
             entry opened).\n",
        );
    } else {
        output.push_str("recent activity (oldest first):\n");
        for line in &child.activity {
            output.push_str(&format!("· {line}\n"));
        }
    }
    output
}

/// Cap on the verbatim task message a deep read renders. `[swarm] max_task_chars`
/// defaults to 8000 and the composed message adds the worker persona, so this
/// shows a normal seat's message in full while keeping one poll bounded.
const INSPECTED_TASK_MESSAGE_CAP: usize = 12_000;

/// The seat's own clock as a receipt word. A delegated seat carries no
/// Older or unstarted roster entries can lack a limit.
fn wall_clock_label(seconds: Option<u64>) -> String {
    match seconds {
        Some(seconds) if seconds > 0 => human_duration(seconds),
        _ => "none (unbounded)".to_string(),
    }
}

/// A compact human duration: `38s`, `4m12s`, `30m`, `1h02m`.
fn human_duration(seconds: u64) -> String {
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3600 {
        match seconds % 60 {
            0 => format!("{}m", seconds / 60),
            remainder => format!("{}m{:02}s", seconds / 60, remainder),
        }
    } else {
        match (seconds % 3600) / 60 {
            0 => format!("{}h", seconds / 3600),
            minutes => format!("{}h{:02}m", seconds / 3600, minutes),
        }
    }
}

/// The roster's short session form (`…f892ff19`) — enough to tell siblings
/// apart in one line; the full id is the digest's `resume` handle.
fn short_session_id(session_id: &str) -> String {
    let chars: Vec<char> = session_id.chars().collect();
    if chars.len() <= 18 {
        return session_id.to_string();
    }
    let tail: String = chars[chars.len() - 8..].iter().collect();
    format!("…{tail}")
}

/// Argument payload for `swarm_apply`. The Big Brain passes the 1-based child
/// index (as surfaced in the `swarm_spawn` result's `artifact.child_index`).
#[derive(Debug, Deserialize)]
struct SwarmApplyArgs {
    child_index: usize,
}

/// `swarm_apply` — apply a single child's captured changes onto the Big Brain's
/// workspace by cherry-picking its commit onto the current branch. Gated by the
/// session's approval policy (it's a mutation, so under `prompt` it stops for
/// approval, like `workspace_patch`). Never called automatically — the Big
/// Brain uses it only when the user explicitly asks to persist a child's work.
///
/// The commit is resolved server-side from the run-derived ref
/// (`refs/oxagent/swarm/<run_id>/<child_index>`) — the `child_index` argument is
/// the only client-supplied identifier, and it's validated against the run.
#[derive(Debug, Default)]
pub struct SwarmApplyTool;

/// P2b: the host-owned apply-policy gate. `Some(refusal)` when the run's
/// policy forbids the planner from applying — the message is the planner's
/// instruction (report artifacts, don't retry). Pure so the contract is
/// unit-testable without an orchestrator.
fn apply_policy_refusal(apply_policy: &str) -> Option<String> {
    match apply_policy {
        "manual" => Some(
            "swarm_apply: the operator set apply policy to MANUAL for this run — \
             child changes stay in their worktrees. Report each artifact id \
             and a summary of what it produced; the operator applies changes \
             by hand."
                .to_string(),
        ),
        // F-SWARM-12: under PR fan-out the landing already happened at child
        // completion — the PR is the review surface, a cherry-pick would
        // bypass it.
        "pr" => Some(
            "swarm_apply: the operator set apply policy to PR for this run — \
             each child's captured work is already published as its own \
             GitHub pull request. Report the pull_request URL (or failure \
             note) from each child's result; do not apply here."
                .to_string(),
        ),
        _ => None,
    }
}

#[async_trait]
impl Tool for SwarmApplyTool {
    fn name(&self) -> &str {
        "swarm_apply"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            include_str!("../../../prompts/swarm-apply-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "child_index": {
                        "type": "integer"
                    }
                },
                "required": ["child_index"]
            }),
        )
        .with_short_description("Apply a child's worktree changes to the main workspace.")
    }

    fn is_mutation(&self) -> bool {
        // Cherry-picks onto the Big Brain's workspace — a real mutation. Under
        // the `prompt` approval policy this stops for approval, same as
        // workspace_patch.
        true
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let orchestrator = ctx.orchestrator.as_ref().ok_or_else(|| {
            Error::Tool(
                "swarm_apply is not available: this run was not launched with Grug Swarm."
                    .to_string(),
            )
        })?;
        let args: SwarmApplyArgs =
            serde_json::from_value(params).map_err(|e| invalid_params("swarm_apply", &e))?;
        if args.child_index == 0 {
            return Err(Error::Tool(
                "swarm_apply: 'child_index' is 1-based — pass a value from the swarm_spawn result."
                    .to_string(),
            ));
        }
        // P2b — host-owned apply policy: under `manual` the operator applies
        // artifacts by hand, and this refusal is the mechanism (not the
        // prompt) that enforces it. Surface it as a tool error the planner
        // can read and act on: report the artifacts, stop trying to apply.
        if let Some(refusal) = apply_policy_refusal(&orchestrator.run_context().apply_policy) {
            return Err(Error::Tool(refusal));
        }
        let outcome = orchestrator
            .apply_child(&ctx.workspace, args.child_index)
            .await?;
        let output = match &outcome {
            shared::swarm::ApplyOutcome::Applied { new_head } => {
                format!(
                    "Applied child {} to the main workspace. New HEAD: {}.",
                    args.child_index,
                    new_head.chars().take(12).collect::<String>()
                )
            }
            shared::swarm::ApplyOutcome::Conflict { message } => {
                format!(
                    "Child {} could not be applied cleanly — the cherry-pick conflicted and the \
                     workspace was left unchanged. Resolve manually if you want this child's work. \
                     Git diagnostic: {message}",
                    args.child_index
                )
            }
            shared::swarm::ApplyOutcome::Rejected { reason } => {
                format!("Child {} was not applied: {reason}", args.child_index)
            }
        };
        // An apply that didn't land (Conflict/Rejected) is surfaced as a tool
        // error so the Big Brain knows to report it rather than treat the
        // (non-)mutation as a success.
        let error = match outcome {
            shared::swarm::ApplyOutcome::Applied { .. } => None,
            _ => Some(output.clone()),
        };
        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output,
            error,
            data: None,
        })
    }
}

/// Argument payload for `grug_agent`. The model fills this per its schema;
/// validation happens at this boundary before the orchestrator is called.
#[derive(Debug, Deserialize)]
struct GrugAgentArgs {
    prompt: String,
    #[serde(default)]
    agent: Option<String>,
    /// Absent inherits the parent seat: `full_access` under a Full Access
    /// session, `read_only` otherwise. Plan mode pins it read-only.
    #[serde(default)]
    access: Option<SwarmTaskAccess>,
    /// Absent means "the seat's default": see [`background_default`].
    #[serde(default)]
    background: Option<bool>,
    #[serde(default)]
    resume: Vec<String>,
    #[serde(default)]
    worktree: Option<bool>,
}

/// Whether a `grug_agent` seat runs detached when the call passes no
/// `background`. The two seats that write the parent's own tree — a
/// full-access child and the direct-write arm — must stay foreground: the
/// parent is told not to edit alongside them, and the checkpoint pinned
/// before the spawn is their rollback. Every other seat (read-only on the
/// shared tree, `workspace_write` in an isolated worktree) cannot touch the
/// parent's tree, so it detaches by default exactly like `swarm_spawn`:
/// holding the planner's turn open for a child's whole lifetime is waiting,
/// not work.
fn background_default(access: SwarmTaskAccess, worktree: Option<bool>) -> bool {
    let writes_the_parent_tree = access == SwarmTaskAccess::FullAccess
        || (access == SwarmTaskAccess::WorkspaceWrite && worktree == Some(false));
    !writes_the_parent_tree
}

/// Validate one subagent prompt: non-empty (the child starts with a fresh
/// context and needs a self-contained contract) and under `cap` (the
/// orchestrator's resolved `[swarm] max_task_chars`). Pure so the contract
/// is unit-testable without an orchestrator.
fn validate_grug_prompt(prompt: &str, cap: usize) -> Result<()> {
    if prompt.trim().is_empty() {
        return Err(Error::Tool(
            "grug_agent: 'prompt' must be non-empty — the child starts with a fresh \
             context and needs a self-contained contract"
                .to_string(),
        ));
    }
    if prompt.chars().count() > cap {
        return Err(Error::Tool(format!(
            "grug_agent: the prompt is {} chars; the cap is {cap} \
             ([swarm] max_task_chars). Split the work — one focused unit per subagent.",
            prompt.chars().count()
        )));
    }
    Ok(())
}

/// `grug_agent` — the single-child face of the delegation family (Grug
/// Agents, P0). The model names the agent (or omits it for roster rotation)
/// and one Small Brain child runs the prompt in a fresh context: `read_only`
/// (default) on the parent's real workspace with its sandbox clamped,
/// `workspace_write` in an isolated worktree whose capture `swarm_apply`
/// lands. Availability: registered whenever `[swarm] enabled` AND at least
/// one agent profile is configured (the roster cascade always yields an
/// effective roster); core-class on the surface — no launch, no keyword,
/// no mode. The result is the compact digest (final answer, changed files,
/// tokens, apply pointer), never the full trajectory.
#[derive(Debug, Default)]
pub struct GrugAgentTool {
    /// Host-resolved agent types (P2): `(name, description)` pairs — the
    /// built-ins plus config/file definitions, name-sorted — enumerated in
    /// the `agent` schema so the model can aim at a type deliberately.
    /// Definitions themselves resolve host-side at call time; the model
    /// never invents surface details.
    pub type_catalog: Vec<(String, String)>,
}

#[async_trait]
impl Tool for GrugAgentTool {
    fn name(&self) -> &str {
        "grug_agent"
    }

    fn schema(&self) -> ToolSchema {
        let agent_description = if self.type_catalog.is_empty() {
            "Small Brain profile to run the child. Omit to rotate through the roster.".to_string()
        } else {
            format!(
                "Small Brain profile to run the child, or an agent type: {}. Omit to rotate through the roster.",
                self.type_catalog
                    .iter()
                    .map(|(name, description)| format!("{name} ({description})"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        ToolSchema::new(
            self.name(),
            include_str!("../../../prompts/grug-agent-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "prompt": {
                        "type": "string",
                        "description": "Self-contained contract: goal, constraints, verification ('done when'). The child sees nothing of this thread."
                    },
                    "agent": {
                        "type": "string",
                        "description": agent_description
                    },
                    "access": {
                        "type": "string",
                        "enum": ["read_only", "workspace_write", "full_access"],
                        "description": "Omit to inherit the parent's seat: full_access under a Full Access session, else read_only. workspace_write: isolated worktree, land via swarm_apply. full_access: child on the REAL workspace; needs operator-armed Full Access."
                    },
                    "background": {
                        "type": "boolean",
                        "description": "Detach: result arrives as a system note. Default for isolated seats; a write seat stays synchronous."
                    },
                    "resume": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "One interrupted child session id to continue."
                    }
                },
                "required": ["prompt"]
            }),
        )
        .with_short_description("Run one subagent on a self-contained task and get its report.")
    }

    fn is_mutation(&self) -> bool {
        // The call itself never touches the parent's workspace: a read_only
        // child is sandbox-clamped, a workspace_write child mutates only its
        // isolated worktree (landing goes through `swarm_apply`, which IS a
        // mutation and gates accordingly).
        false
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let orchestrator = ctx.orchestrator.as_ref().ok_or_else(|| {
            Error::Tool(
                "grug_agent is not available: this run was not wired with the Grug Agents \
                 orchestrator (it needs [swarm] enabled and at least one configured \
                 profile)."
                    .to_string(),
            )
        })?;
        let args: GrugAgentArgs =
            serde_json::from_value(params).map_err(|e| invalid_params("grug_agent", &e))?;
        validate_grug_prompt(&args.prompt, orchestrator.max_task_chars())?;
        if args.resume.len() > 1 {
            return Err(Error::Tool(
                "grug_agent: pass ONE resume id per call — resuming several children is a \
                 wave (swarm_spawn)"
                    .to_string(),
            ));
        }
        // The seat this call runs at: an explicit tier wins, an omitted one
        // inherits the parent's (a Full Access session hands its own reach to
        // its children), and plan mode pins the seat read-only.
        let access = match args.access {
            Some(requested) => requested,
            None if ctx.plan_mode => shared::swarm::SwarmTaskAccess::ReadOnly,
            None if orchestrator.run_context().full_access_children => {
                shared::swarm::SwarmTaskAccess::FullAccess
            }
            None => shared::swarm::SwarmTaskAccess::ReadOnly,
        };
        // Plan mode is read-only by enforcement, not by tool visibility: a
        // child that writes the REAL tree (full access, or the direct-write
        // arm) is a mutation from the parent's seat. A worktree-isolated
        // workspace_write child stays admissible — nothing lands without
        // swarm_apply, which gates as a mutation itself.
        if ctx.plan_mode
            && (access == shared::swarm::SwarmTaskAccess::FullAccess
                || (access == shared::swarm::SwarmTaskAccess::WorkspaceWrite
                    && args.worktree == Some(false)))
        {
            return Err(Error::Tool(
                "grug_agent: plan mode is read-only — a child writing the real workspace \
                 (full_access or direct writes) cannot run until the plan is approved"
                    .to_string(),
            ));
        }
        let outcome = orchestrator
            .grug_agent(shared::swarm::GrugAgentRequest {
                agent: args.agent,
                prompt: args.prompt,
                access: Some(access),
                background: args
                    .background
                    .unwrap_or_else(|| background_default(access, args.worktree)),
                resume: args.resume,
                worktree: args.worktree,
            })
            .await?;
        match outcome {
            shared::swarm::GrugAgentOutcome::Completed { result } => {
                let (output, error) = render_grug_digest(&result);
                // The seat this call actually ran at: an omitted access
                // inherits the session's tier, so the receipt states the
                // resolution rather than echoing the request.
                let seat = match access {
                    shared::swarm::SwarmTaskAccess::ReadOnly => {
                        shared::swarm::ResolvedSeatAccess::read_only()
                    }
                    shared::swarm::SwarmTaskAccess::FullAccess => {
                        shared::swarm::ResolvedSeatAccess::full_direct()
                    }
                    shared::swarm::SwarmTaskAccess::WorkspaceWrite => {
                        shared::swarm::ResolvedSeatAccess::workspace_write()
                    }
                };
                let output = format!("access: {}\n{output}", seat.label());
                Ok(ToolResult {
                    tool_name: self.name().to_string(),
                    output,
                    error,
                    data: None,
                })
            }
            shared::swarm::GrugAgentOutcome::Launched {
                child_index,
                specialist,
                task_preview,
            } => {
                let output = format!(
                    "Grug agent '{specialist}' (child {child_index}) launched in the \
                     background: its result arrives automatically as a system note when it \
                     finishes. Keep working or yield without a tool call for a bounded wait. \
                     No polling needed.\nTask: {task_preview}"
                );
                Ok(ToolResult {
                    tool_name: self.name().to_string(),
                    output,
                    error: None,
                    data: None,
                })
            }
        }
    }
}

/// Render one subagent's result as the tool output: status line, final
/// answer, changed files + apply pointer (write children), resume hint for
/// non-finished children, token cost. The single-child sibling of
/// [`summarize_for_big_brain`] — the model integrates from this text while
/// the full trajectory stays inspectable in the child session.
fn render_grug_digest(result: &GrubRunResult) -> (String, Option<String>) {
    let status_word = match result.status {
        GrubRunStatus::Completed => "completed",
        GrubRunStatus::MaxIterations => "stopped at its iteration budget",
        GrubRunStatus::Cancelled => "was cancelled",
        GrubRunStatus::Failed => "failed",
    };
    let mut out = format!(
        "Subagent '{}' (session {}) {status_word}.\n",
        result.specialist, result.session_id
    );
    if let Some(answer) = result
        .final_response
        .as_deref()
        .filter(|answer| !answer.trim().is_empty())
    {
        out.push_str("\n--- Report ---\n");
        out.push_str(answer.trim_end());
        out.push('\n');
    }
    if let Some(error) = result.error.as_deref() {
        out.push_str(&format!("\nError: {error}\n"));
    }
    if !result.changed_files.is_empty() {
        out.push_str(&format!(
            "\nFiles changed ({}): {}\n",
            result.changed_files.len(),
            result.changed_files.join(", ")
        ));
    }
    if let Some(artifact) = &result.artifact {
        if artifact.status == "captured" {
            let idx = artifact
                .child_index
                .map(|n| n.to_string())
                .unwrap_or_else(|| "?".to_string());
            let commit = artifact
                .commit_sha
                .as_deref()
                .map(|sha| sha.chars().take(12).collect::<String>())
                .unwrap_or_default();
            out.push_str(&format!(
                "\nWork captured to {} (commit {commit}). Call swarm_apply with child_index \
                 {idx} to land it on this workspace when the user asks.\n",
                artifact.ref_name.as_deref().unwrap_or("its ref"),
            ));
        }
    }
    if matches!(
        result.status,
        GrubRunStatus::MaxIterations | GrubRunStatus::Cancelled
    ) {
        out.push_str(&format!(
            "\nThe child did not finish — resume it later with grug_agent {{ resume: \
             [\"{}\"] }}.\n",
            result.session_id
        ));
    }
    out.push_str(&format!(
        "\nTokens: {} (prompt {}, completion {})",
        result.total_tokens, result.prompt_tokens, result.completion_tokens
    ));
    let error = result_error(result);
    (out, error)
}

/// `swarm_channel` — sibling communication inside a Grug Swarm wave. Children
/// post short notes (interface contracts, discoveries, "I own this file") and
/// read what their siblings posted. The board is wave-scoped and host-owned
/// (`SharedWaveChannel`); broadcast-only, bounded. Available only when the run
/// was wired with a channel — swarm child runs with `[swarm] child_channel` on
/// (the default).
#[derive(Debug, Default)]
pub struct SwarmChannelTool;

#[derive(Deserialize)]
struct SwarmChannelArgs {
    action: String,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    since: Option<u64>,
}

#[async_trait]
impl Tool for SwarmChannelTool {
    fn name(&self) -> &str {
        "swarm_channel"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            "Post a note to your swarm wave's shared channel or read the notes \
             your sibling workers have posted. Use it to claim files, share \
             interface contracts, and stay consistent — not for chatter.",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["post", "read"],
                        "description": "`post` publishes `message` to the wave; `read` returns the notes you have not seen yet (the host tracks your read position — no cursor bookkeeping needed). Pass `since: 0` for the full board."
                    },
                    "message": {
                        "type": "string",
                        "description": "The note body (post only). Short and concrete: contracts, claims, decisions. HARD CAP 4,000 characters — longer posts are REJECTED outright, so write the short version and point siblings at a file for detail (generation time is the wave's critical path; one oversized note cost a live wave 5 minutes)."
                    },
                    "since": {
                        "type": "integer",
                        "description": "read only: return notes with a sequence number greater than this instead of your unread notes (0 = the whole board)."
                    }
                },
                "required": ["action"]
            }),
        )
        .with_short_description("Post a note to your swarm wave or read siblings' notes.")
    }

    fn is_mutation(&self) -> bool {
        // The wave board is coordination state, not workspace state — posting
        // never touches the worktree.
        false
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let channel = ctx.wave_channel.as_ref().ok_or_else(|| {
            Error::Tool(
                "swarm_channel is not available: this run has no wave channel bound \
                 (it is not a swarm child run, or sibling communication is disabled)."
                    .to_string(),
            )
        })?;
        let args: SwarmChannelArgs =
            serde_json::from_value(params).map_err(|e| invalid_params("swarm_channel", &e))?;
        match args.action.as_str() {
            "post" => {
                let message = args.message.unwrap_or_default();
                let note = channel.post(String::new(), message).await?;
                Ok(ToolResult {
                    tool_name: self.name().to_string(),
                    output: format!(
                        "Posted note #{} to the wave. Siblings receive it on \
                         their next read or at their next iteration boundary.",
                        note.seq
                    ),
                    error: None,
                    // Side-channel for the runner loop: the runner emits the
                    // live `WaveNotePosted` activity from this marker so the
                    // operator's board feed updates without a poll, and the
                    // channel is the delivery mechanism (siblings get the
                    // note via their own cursor/injection).
                    data: Some(serde_json::json!({ "wave_note_posted": note })),
                })
            }
            "read" => {
                let total = channel.note_count();
                let posters = channel.posting_authors();
                // Sibling presence, not just note bodies: a child that
                // consults an apparently quiet board should still see that
                // workers are out there coordinating.
                let presence = if posters > 0 {
                    format!(", {posters} worker(s) have posted")
                } else {
                    String::new()
                };
                let (notes, scope) = match args.since {
                    Some(since) => (channel.read(since).await?, "history".to_string()),
                    // Bare read = the host-managed unread cursor: exactly the
                    // notes this child has not been shown yet (by this read,
                    // an earlier read, or the runner's automatic injection).
                    None => (channel.read_unread().await?, "new".to_string()),
                };
                let count = notes.len();
                Ok(ToolResult {
                    tool_name: self.name().to_string(),
                    output: if count == 0 {
                        format!("No {scope} wave notes (board total: {total}{presence}).")
                    } else {
                        let body = notes
                            .iter()
                            .map(|note| format!("#{} [{}] {}", note.seq, note.author, note.message))
                            .collect::<Vec<_>>()
                            .join("\n");
                        format!(
                            "{count} {scope} wave note(s), board total {total}{presence}:\n{body}"
                        )
                    },
                    error: None,
                    data: Some(serde_json::json!({ "notes": notes })),
                })
            }
            other => Err(Error::Tool(format!(
                "swarm_channel: unknown action `{other}` — use `post` or `read`"
            ))),
        }
    }
}

/// Construct the swarm tools as trait objects, ready to hand to
/// the runtime catalog builder. One call site, one place that knows the
/// concrete tool types: `swarm_spawn` (fan out), `swarm_status` (recheck a
/// detached wave), `swarm_apply` (persist a child's work), and — when sibling
/// communication is on — `swarm_channel`.
pub fn swarm_tools(child_channel: bool) -> Vec<std::sync::Arc<dyn Tool>> {
    let mut tools: Vec<std::sync::Arc<dyn Tool>> = vec![
        std::sync::Arc::new(SwarmSpawnTool) as std::sync::Arc<dyn Tool>,
        std::sync::Arc::new(SwarmStatusTool) as std::sync::Arc<dyn Tool>,
        std::sync::Arc::new(SwarmSteerTool) as std::sync::Arc<dyn Tool>,
        std::sync::Arc::new(SwarmApplyTool) as std::sync::Arc<dyn Tool>,
    ];
    if child_channel {
        tools.push(std::sync::Arc::new(SwarmChannelTool) as std::sync::Arc<dyn Tool>);
    }
    tools
}

/// The Grug Agents surface (P0): the single-child `grug_agent` tool.
/// Registration-armed exactly when `[swarm] enabled` AND ≥1 Small Brain is
/// configured (the same rule consult uses), so the schema only exists when
/// the capability is real — no dead schema. Core-class once registered: the
/// session gates never hold it out, because "the model judges when to
/// delegate" is the whole point of the tool.
pub fn grug_agent_tools(type_catalog: Vec<(String, String)>) -> Vec<std::sync::Arc<dyn Tool>> {
    vec![std::sync::Arc::new(GrugAgentTool { type_catalog }) as std::sync::Arc<dyn Tool>]
}

#[cfg(test)]
mod tests;
