use super::*;

use std::hash::{Hash, Hasher};

mod context;
mod entrypoints;
mod final_gates;
pub(crate) mod holds;
mod phases;
mod prompt_prep;
mod prompts;
mod run_ledger;
mod session_context;
mod support;
mod tool_exec;
use final_gates::FinalAnswerContext;
// The per-response tool-call ceiling lives next to the loop that enforces it;
// re-exported for the test build only, so the crate's tests can pin the number
// instead of restating it (a plain `pub(crate) use` is an unused import in the
// library build, where nothing outside the test module names it).
#[cfg(test)]
pub(crate) use context::MAX_PARALLEL_TOOL_CALLS_PER_WAVE;
#[cfg(test)]
pub(crate) use context::MAX_TOOL_CALLS_PER_TURN;
use holds::{GateTier, HoldState, PressureNudgeTier, MAX_INSPECTION_NUDGES};

/// Which budget checkpoints a run has already been given. Each fires once; the
/// flags survive the loop because a restart extends the allowance without
/// re-announcing a note the model already read.
#[derive(Default)]
pub(crate) struct BudgetNotes {
    mid: bool,
    late: bool,
}

/// The note this iteration earns, if any. Thresholds scale with the ceiling — a
/// 20-turn chat and a 280-turn benchmark cell both hear it in their own back
/// third — and a tiny or uncapped budget gets nothing: the note is about runway,
/// so it is noise on a sprint and impossible on an unbounded run.
pub(crate) fn budget_checkpoint_note(
    budget: &IterationBudget,
    notes: &mut BudgetNotes,
) -> Option<String> {
    let cap = budget.granted();
    let remaining = budget.remaining()?;
    if cap <= 10 {
        return None;
    }
    let template =
        if remaining <= cap / 3 && remaining > BUDGET_CHECKPOINT_FINAL_TURNS && !notes.mid {
            notes.mid = true;
            crate::prompts::BUDGET_CHECKPOINT_MID
        } else if remaining <= BUDGET_CHECKPOINT_FINAL_TURNS && !notes.late {
            notes.late = true;
            crate::prompts::BUDGET_CHECKPOINT_LATE
        } else {
            return None;
        };
    Some(
        template
            .replace("{remaining}", &remaining.to_string())
            .replace("{cap}", &cap.to_string()),
    )
}

/// The last-stretch threshold: turns left, not a fraction, because "ten turns
/// left" is the number a model can act on.
const BUDGET_CHECKPOINT_FINAL_TURNS: usize = 10;
use phases::{
    IterationContext, PreparedIteration, ProviderCallContext, ProviderCallOutcome,
    ToolBranchContext, TurnAccountingContext,
};
use support::{
    args_are_similar, arguments_preview, emit_context_pressure, failure_signature,
    host_environment_probe, inspection_fingerprint, instruction_display_path,
    instruction_file_hash, is_action_phase_tool_name, is_plan_mode_tool_name, is_plan_tool,
    is_progress_tool_name, is_success_chain_transparent, nearest_instruction_file,
    needs_tool_wire_repair, next_success_chain_candidate, pressure_level, pressure_level_name,
    process_exec_makes_progress, process_failure_digest, prune_spool_dir, reasoning_degeneration,
    render_background_updates, render_instruction_injection, render_instruction_refresh,
    render_pressure_nudge, render_wave_note_injection, repair_interrupted_tool_results,
    result_is_spool_read, row_tool_output_cap, tool_call_fingerprint, tool_call_target_path,
    tool_failure_fingerprint, tool_result_audio_message, tool_result_content,
    tool_result_screenshot_message, tool_results_have_audio, truncate_tool_output,
    workspace_action_expected, PressureNudgeNumbers, MAX_ONDEMAND_INSTRUCTION_FILES,
    MAX_ONDEMAND_PER_BOUNDARY, TRUNCATION_PRESSURE_THRESHOLD,
};

/// Which audit write a persist performs. Mid-run checkpoints upsert only the
/// rows the store has not yet persisted; the terminal persist keeps the
/// delete+insert-all replace that owns the run's end-state rows.
pub(crate) enum AuditPersistMode {
    Checkpoint,
    Terminal,
}

/// The swarm tools held out of a session's per-session surface unless the
/// session enables the mode (`oxagent.swarm_tools` — stamped by the swarm
/// launch, settable via PATCH): `swarm_spawn` (fan out), `swarm_apply`
/// (persist child work), and `swarm_status` (recheck a detached wave) are the
/// wave family — heavy schemas the gate exists to keep off the cached prefix —
/// and `swarm_channel` (the wave note board) stays launch-only: a chat run
/// binds no board, so its schema could only ever reach the "no wave channel
/// Bound" error. The registration set is `swarm::swarm_tools()`;
/// the runtime's `swarm_tool_names_stay_in_sync_with_the_swarm_registration`
/// drift guard fails the build if these lists diverge.
pub const SWARM_TOOL_NAMES: &[&str] = &[
    "swarm_spawn",
    "swarm_apply",
    "swarm_status",
    "swarm_steer",
    "swarm_channel",
];

/// The wave family — the members of [`SWARM_TOOL_NAMES`] admitted by the same
/// explicit enables as the rest of the family (see `swarm_gate_admits`).
/// `swarm_status` and `swarm_steer` ride with the wave pair: they can only
/// reach a wave this surface could have launched.
pub(crate) const SWARM_WAVE_TOOLS: &[&str] =
    &["swarm_spawn", "swarm_apply", "swarm_status", "swarm_steer"];

/// The single-subagent face of the Grug delegation family: `grug_agent` rides
/// the surface under the same explicit enables as the wave pair (arming =
/// `[swarm] enabled` AND ≥1 Small Brain; admission = the mode gate below).
/// Deliberately NOT in [`SWARM_TOOL_NAMES`]; the runtime drift guard pins this
/// against the registration.
pub const GRUG_CORE_TOOL_NAMES: &[&str] = &["grug_agent"];

/// The delegation-family tools whose FULL contract rides the wire when the
/// Subagents pill arms the session (`GrugSurface::On`). A pill-armed chat
/// carries no planner brief, so the one-line summary is otherwise the only
/// thing the model ever sees — and Tier B delivers the full text only with
/// the tool's first result, which never fires when the model never calls the
/// tool (the cold-start: armed surface, zero delegation). `grug_agent` is the
/// pill session's delegation face — its contract also routes two or more
/// independent chunks to `swarm_spawn` and documents the `background: true` detach;
/// `swarm_apply` rides along at half a kilobyte. `swarm_spawn` deliberately
/// stays distilled: its full prose is ~3.2 KB, and a launched wave reads the
/// contract from the planner brief, not the wire. Members must stay inside
/// the family + wave pair (pinned by test).
pub(crate) const GRUG_FULL_CONTRACT_TOOLS: &[&str] = &["grug_agent", "swarm_apply"];

/// Cap on the workspace-relative paths reported in `AgentResponse
/// .files_changed`. A run that rewrote hundreds of files still reports a
/// bounded head of the sorted list — the signal exists so a user can see
/// whether the run touched the files their question was about, not to
/// re-render the whole diff.
pub(crate) const MAX_FILES_CHANGED_REPORTED: usize = 12;

/// The inspection guard's cold-start grace (harness review item 10): the
/// evidence counters accumulate from turn 1, but the nudge itself waits out
/// `[agent.loop] inspection_grace_seconds` - legitimate unfamiliar-repo
/// exploration repeats reads several times in the first seconds, and a nudge
/// there interrupts real discovery. `0` disables the grace.
fn inspection_grace_elapsed(grace_seconds: u64, elapsed: std::time::Duration) -> bool {
    grace_seconds == 0 || elapsed >= std::time::Duration::from_secs(grace_seconds)
}

/// The pre-mutation audit allowance: while a run has made NO workspace
/// progress, the nudge waits out `max(grace, this floor)`. An audit-first
/// session legitimately reads for minutes before its first mutation — a
/// flash-model UI audit armed a 30 s grace at 32 s, mid-audit, firing the
/// nudge twice 4 s apart. Read-only research runs
/// never mutate, so they still arm — at the floor, keeping bounded
/// protection. Once the first progress lands, the standard grace governs
/// (and `made_progress` already resets the nudge counter).
const INSPECTION_AUDIT_GRACE_FLOOR_SECONDS: u64 = 120;

/// Whether the inspection nudge may fire yet: the configured grace must have
/// elapsed, and before the first workspace progress the audit floor applies
/// (`max(grace, floor)` — see [`INSPECTION_AUDIT_GRACE_FLOOR_SECONDS`]).
/// A `0` grace is the explicit opt-out and stays armed immediately.
fn inspection_grace_armed(
    grace_seconds: u64,
    elapsed: std::time::Duration,
    workspace_progress_seen: bool,
) -> bool {
    if grace_seconds == 0 {
        return true;
    }
    if workspace_progress_seen {
        inspection_grace_elapsed(grace_seconds, elapsed)
    } else {
        inspection_grace_elapsed(
            grace_seconds.max(INSPECTION_AUDIT_GRACE_FLOOR_SECONDS),
            elapsed,
        )
    }
}

/// Whether the inspection-thrash signals cross a nudge threshold AND the
/// cold-start grace has elapsed - the grace gates the *nudge*, never the
/// counters, so post-grace decisions still see the full pre-grace history.
/// Two thresholds, one per signal: the per-turn no-progress streak climbs
/// `threshold` while the cumulative repeat counter climbs `repeat_threshold`
/// — a run re-presenting already-seen evidence hundreds of times keeps its
/// streak at zero with fresh needles, so the repeat signal needs its own,
/// much lower cadence.
fn inspection_thrash_detected(
    no_progress_streak: usize,
    repeat_calls: usize,
    threshold: usize,
    repeat_threshold: usize,
    grace_elapsed: bool,
) -> bool {
    grace_elapsed && (no_progress_streak >= threshold || repeat_calls >= repeat_threshold)
}

/// Whether the named tool is admitted to a surface under the per-session swarm
/// gate. Core tools pass unconditionally. The delegation family (grug_agent
/// and the wave pair) rides the wire ONLY on an explicit enable: the swarm
/// launch's stamp (`oxagent.swarm_tools`), the Subagents pill's On, or a
/// scored harness run whose scoped config owns the surface
/// (`domain_tools_on_demand = false` — a scored suite that allows the swarm
/// tools names them in its task allowlist and must not depend on session
/// state).
/// Message keywords never admit the family; a launched swarm must not be
/// de-armed mid-flight, so the stamp outranks an Off pill. `swarm_channel`
/// passes on the launch stamp only (a non-launched run binds no board, so its
/// schema would only reach the dead-channel error).
fn swarm_gate_admits(
    name: &str,
    swarm_tools: bool,
    grug_surface: GrugSurface,
    domain_table_full: bool,
) -> bool {
    if name == "swarm_channel" {
        return swarm_tools;
    }
    if !GRUG_CORE_TOOL_NAMES.contains(&name) && !SWARM_WAVE_TOOLS.contains(&name) {
        return true;
    }
    swarm_tools || grug_surface == GrugSurface::On || domain_table_full
}

/// Whether a tool rides the wire surface under the per-session domain gate:
/// core tools always; domain tools ([`shared::types::DOMAIN_TOOLS`]) only when
/// the session admitted them (keyword match on the send or a persisted
/// `oxagent.domain_tools` admission). With
/// `[agent.loop] domain_tools_on_demand = false` the resolver admits the whole
/// table, so this reduces to unconditional passage for every name.
///
/// The wave pair is IN the domain table (so the scoped-config hold-out and
/// `/benchmark-mode`'s whole-table admission cover it) but its admission lives
/// entirely in `swarm_gate_admits` — this gate passes the pair through so the
/// two chained filters don't AND into a double gate an explicitly enabled
/// session could never satisfy.
fn domain_gate_admits(name: &str, admitted: &HashSet<String>) -> bool {
    if SWARM_WAVE_TOOLS.contains(&name) {
        return true;
    }
    !shared::types::DOMAIN_TOOLS
        .iter()
        .any(|tool| tool.name == name)
        || admitted.contains(name)
}

/// Tools held out of a goal-driven run's surface entirely (`channel ==
/// [`shared::goal::GOAL_CHANNEL`]): a goal runs autonomously, and both of
/// these park the loop on the operator — `enter_plan_mode` flips the session
/// read-only and gates the run's end behind a plan approval, `question`
/// Blocks mid-run on a clarifying ask. The goal drain's real run did
/// exactly that: it planned, presented, and sat pending for minutes until a
/// nudge. The plan gate is the other half: `plan_mode` never arms on a goal
/// run even when the session override is set (the runner's local flag).
pub const GOAL_AUTONOMY_EXCLUDED_TOOLS: &[&str] = &["enter_plan_mode", "question"];

/// Whether a tool rides the surface under the goal-autonomy gate: every tool
/// passes on a non-goal run; the excluded pair passes only off goal runs.
fn goal_gate_admits(name: &str, goal_run: bool) -> bool {
    !goal_run || !GOAL_AUTONOMY_EXCLUDED_TOOLS.contains(&name)
}

/// Whether a tool rides the surface under the repo-index gate: the native
/// index family (`repo_context`/`repo_symbols`/`repo_map`) resolves against a
/// git repository, so a session whose workspace has no `.git` sees none of it —
/// no schemas, no tool index, no dispatch. Conditioning, not a runtime error:
/// the tools answer correctly here, they just have nothing to index. Every
/// other tool passes unconditionally.
fn repo_index_gate_admits(name: &str, git_workspace: bool) -> bool {
    !tools::REPO_INDEX_TOOLS.contains(&name) || git_workspace
}

/// Whether a workspace path looks like a test suite rather than shipped source
///: a `test`/`tests`/`__tests__`/`spec(s)` directory component,
/// or a file named in the common test conventions (`*.test.*`, `*_test.*`,
/// `*.spec.*`, `*_spec.*`, `test-*`/`test_*` prefixes). Component- and
/// naming-level matching, deliberately not a plain substring: `src/latest.js`
/// is not a suite.
pub(crate) fn is_testish_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let mut components = std::path::Path::new(&lower).components().peekable();
    let file_name = components
        .next_back()
        .and_then(|c| c.as_os_str().to_str())
        .unwrap_or("")
        .to_string();
    let dir_part = &lower[..lower.len().saturating_sub(file_name.len())];
    if [
        "test",
        "tests",
        "__tests__",
        "spec",
        "specs",
        // Scratch: this loop's own repos keep headless suites there
        // (e.g. starcraft-clone's `scratch/test-attack.mjs` regression probe).
        "scratch",
    ]
    .iter()
    .any(|dir| dir_part.contains(&format!("/{dir}/")) || dir_part.starts_with(&format!("{dir}/")))
    {
        return true;
    }
    file_name.contains(".test.")
        || file_name.contains("_test.")
        || file_name.contains(".spec.")
        || file_name.contains("_spec.")
        || file_name.starts_with("test-")
        || file_name.starts_with("test_")
        || file_name == "test"
}

/// Whether an executed command line plausibly ran tests ('s
/// complement: the run must have exercised a suite, not only its own new
/// checks). Token-level matching — a token containing `test`/`spec` — which
/// errs in the safe direction for a *nudge*: a false positive (e.g. a file
/// named `latest.js`) suppresses a nudge, never injects a spurious one.
pub(crate) fn command_runs_tests(command_line: &str) -> bool {
    command_line
        .to_ascii_lowercase()
        .split_whitespace()
        .any(|token| token.contains("test") || token.contains("spec"))
}

/// Verification-shaped `process_exec` calls from a finished run, projected
/// onto the flight receipt (e2e audit F-E2E-4a): ordinary OxLoop receipts
/// reported `verification_count: 0` even when the run executed the
/// repo's suites via `process_exec` — the benchmark runner was the only
/// `FlightVerification` producer, so the receipt's verification story was
/// structurally empty for normal sessions. The predicate is the same
/// `command_runs_tests` the verification nudge and the budget-death
/// diagnostic use, so the receipt, the nudge, and the terminal summary can
/// never disagree about what counts as running tests.
/// P3 eval hook: a trajectory delegated when any step carries a successful
/// `grug_agent`/`swarm_spawn` call — a failed delegation is not a
/// delegation. Single source for the receipt's `subagent_used` stamp.
pub(crate) fn subagent_used_in_steps(steps: &[TrajectoryStep]) -> bool {
    steps.iter().any(|step| {
        step.tool_results.iter().any(|result| {
            (result.tool_name == "grug_agent" || result.tool_name == "swarm_spawn")
                && result.error.is_none()
        })
    })
}

pub(crate) fn receipt_verifications_from_steps(
    receipt_id: &str,
    base_ordinal: usize,
    steps: &[memory::AgentRunStepRecord],
) -> Vec<memory::FlightVerification> {
    let mut verifications = Vec::new();
    let mut ordinal = base_ordinal;
    for step in steps {
        for call in &step.tool_calls {
            if call.name != "process_exec" {
                continue;
            }
            let Some(command_line) = process_exec_command_line(&call.arguments) else {
                continue;
            };
            if !command_runs_tests(&command_line) {
                continue;
            }
            // Matched by tool name, the same simplification the flight
            // tool-call projection uses — at most one exec result per step
            // is distinguishable.
            let result = step
                .tool_results
                .iter()
                .find(|result| result.tool_name == "process_exec");
            let output = result
                .map(|result| result.output.as_str())
                .unwrap_or("")
                .to_string();
            verifications.push(memory::FlightVerification {
                receipt_id: receipt_id.to_string(),
                ordinal,
                command: command_line,
                success: result.map(|result| result.error.is_none()).unwrap_or(false),
                exit_code: None,
                output: memory::storage_compaction::bound_verification_output(output),
                executed_at: step.started_at,
            });
            ordinal += 1;
        }
    }
    verifications
}

/// Rebuild the command line from a `process_exec` call's arguments
/// (`{"command": ..., "args": [...]}`); `None` when the arguments do not
/// parse — a malformed row is skipped, never guessed.
fn process_exec_command_line(arguments: &serde_json::Value) -> Option<String> {
    let command = arguments.get("command")?.as_str()?.to_string();
    let args: Vec<String> = arguments
        .get("args")
        .and_then(|args| args.as_array())
        .map(|args| {
            args.iter()
                .filter_map(|arg| arg.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let mut line = command;
    for arg in args {
        line.push(' ');
        line.push_str(&arg);
    }
    Some(line)
}

/// Whether a final answer reads as a mid-thought "here's what I'm about to do"
/// Narration rather than a report: future/continuation
/// intent markers over lowercase prose. Conservative by construction — it only
/// ever fires alongside "zero tool calls and zero changes this run", so the
/// worst false positive asks a do-nothing run to state its results plainly.
pub(crate) fn is_unfinished_narration(prose: &str) -> bool {
    let lower = prose.to_ascii_lowercase();
    lower.starts_with("continuing")
        || lower.contains("let me ")
        || lower.contains("i'll ")
        || lower.ends_with("i'll")
        || lower.contains("i will ")
        || lower.contains("i am going to ")
        || lower.contains("i'm going to ")
        || lower.ends_with("and then")
        || lower.ends_with("then i")
}

/// Audit record for a content-empty provider response: a
/// reasoning-only turn on a reasoning model can bill ~1k completion tokens with
/// zero visible output, and without this record the paid reasoning vanishes —
/// no step row, no transcript trace, only the usage event. Same principle as
/// the completion-gate held-turn fix: a billed turn leaves its thinking behind.
pub(crate) fn empty_response_step(
    iteration: usize,
    turn: &turn_source::ModelTurn,
) -> TrajectoryStep {
    let now = Utc::now();
    TrajectoryStep {
        iteration,
        llm_content: String::new(),
        finish_reason: turn.finish_reason.clone(),
        tool_calls: Vec::new(),
        tool_results: Vec::new(),
        tool_timings: Vec::new(),
        started_at: now,
        finished_at: Some(now),
        llm_reasoning: turn.reasoning_content.clone(),
        prompt_tokens: turn.usage.prompt_tokens,
        completion_tokens: turn.usage.completion_tokens,
        total_tokens: turn.usage.total_tokens,
        reasoning_tokens: turn.usage.reasoning_tokens,
        reasoning_tokens_estimate: estimate_visible_reasoning_tokens(
            turn.reasoning_content.as_deref(),
        ),
        usage_source: turn.usage.total_tokens_source.as_str().to_string(),
        provider_attempts: turn.usage.provider_attempts,
        raw_usage: turn.usage.raw_usage.clone(),
        stream_open_ms: turn.stream_timing.open_ms,
        first_token_ms: turn.stream_timing.first_token_ms,
        stream_decode_ms: turn.stream_timing.decode_ms,
        reasoning_decode_ms: turn.stream_timing.reasoning_decode_ms,
        content_decode_ms: turn.stream_timing.content_decode_ms,
    }
}

/// What the runner does with a turn whose leaked tool-call markup yielded no
/// executable tool call (see [`Agent::handle_leaked_markup_without_calls`]).
pub(crate) enum LeakedMarkupDisposition {
    /// Held once with the syntax nudge; the loop continues.
    Held,
    /// The markup-stripped remainder reads as a real answer — honor the turn
    /// as a normal final response.
    SubstantiveProse,
}

/// Whether markup-stripped prose reads as a real answer rather than another
/// fragment of mangled markup : roughly one sentence of
/// remaining text. A second turn can strip to nothing; a genuine
/// report keeps its text after the markup spans are removed.
fn is_substantive_prose(prose: &str) -> bool {
    prose.trim().chars().count() >= 80
}

/// Wire leaked-markup calls into real `ToolCall`s : ids
/// are synthesized, JSON arguments pass through untouched, and bare
/// `name: text` arguments are shaped against the tool's wire schema — the
/// first required string property receives the text, so a leaked
/// `glob: src/**` becomes `{"pattern": "src/**"}`. Calls naming tools outside
/// the current request's schema set are dropped: the executor rejects
/// undeclared tools anyway, and dropping keeps a phantom name from holding
/// the turn. A call whose arguments end up mis-shaped still executes — the
/// tool's own missing-field error is model-visible and steers the next turn
/// back to structured calls.
fn shape_recovered_tool_calls(
    calls: &[crate::text_tool_calls::RawTextToolCall],
    schemas: &[ToolSchema],
    iteration: usize,
) -> Vec<ToolCall> {
    let mut shaped = Vec::with_capacity(calls.len());
    for (index, call) in calls.iter().enumerate() {
        let Some(schema) = schemas.iter().find(|schema| schema.name == call.name) else {
            continue;
        };
        let arguments = match &call.arguments {
            crate::text_tool_calls::RawToolArguments::Json(value) => value.clone(),
            crate::text_tool_calls::RawToolArguments::Bare(text) => {
                match bare_argument_property(&schema.parameters) {
                    Some(property) if !text.is_empty() => serde_json::json!({ (property): text }),
                    _ => serde_json::json!({}),
                }
            }
        };
        shaped.push(ToolCall {
            id: format!("text-{iteration}-{index}"),
            name: call.name.clone(),
            arguments,
        });
    }
    shaped
}

/// The schema property that receives bare `name: text` arguments: the first
/// required property typed as a string, falling back to the first required
/// property, then the first declared property. Tools whose shape fits none of
/// that return `None`; the call then carries empty arguments and the tool's
/// own missing-field error steers the model back to structured calls.
fn bare_argument_property(schema: &serde_json::Value) -> Option<&str> {
    let properties = schema.get("properties")?.as_object()?;
    let required: Vec<&str> = schema
        .get("required")
        .and_then(serde_json::Value::as_array)
        .map(|names| names.iter().filter_map(serde_json::Value::as_str).collect())
        .unwrap_or_default();
    let is_string_property = |name: &str| {
        properties
            .get(name)
            .and_then(|property| property.get("type"))
            .and_then(serde_json::Value::as_str)
            == Some("string")
    };
    required
        .iter()
        .copied()
        .find(|name| is_string_property(name))
        .or_else(|| required.first().copied())
        .or_else(|| properties.keys().next().map(String::as_str))
}

/// Bounded discovery of the workspace's existing suite files for the
/// Verification nudge: depth-1 listings of the conventional
/// suite directories plus top-level test-convention files, capped so a huge
/// tree cannot make the gate expensive. Returns workspace-relative paths.
///
/// `scratch` is deliberately absent: a scratch directory holds plans and probe
/// harnesses (this repo's own `docs/scratch/`), and a discovered file there is
/// not something a workspace suite can run. A touched file *inside* a scratch
/// directory still reads as test-shaped via [`is_testish_path`] — the location
/// of a file the run edited is evidence, the existence of scratch files is not.
pub(crate) fn discover_suite_files(workspace: &std::path::Path) -> Vec<String> {
    const SUITE_DIRS: &[&str] = &["test", "tests", "spec", "specs", "__tests__"];
    let mut suites = Vec::new();
    for dir in SUITE_DIRS {
        let entries = std::fs::read_dir(workspace.join(dir));
        let Ok(entries) = entries else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let rel = format!("{dir}/{name}");
            if is_testish_path(&rel) && !suites.contains(&rel) {
                suites.push(rel);
            }
            if suites.len() >= 8 {
                return suites;
            }
        }
    }
    discover_rust_inline_suites(workspace, &mut suites);
    suites
}

/// Whether a workspace-relative path a run touched counts as an edit to
/// shipped source. Test-shaped paths and runtime bookkeeping under `.oxagent/`
/// are not source; neither is a path that leaves the workspace, which is what
/// distinguishes a scratch file a tool wrote outside the tree (a failed `/tmp`
/// write still reports its path) from a real edit.
pub(crate) fn counts_as_source_edit(path: &str) -> bool {
    let candidate = std::path::Path::new(path);
    use std::path::Component;
    if candidate.components().any(|component| {
        matches!(
            component,
            Component::Prefix(_) | Component::RootDir | Component::ParentDir
        )
    }) {
        return false;
    }
    !is_testish_path(path) && !shared::workspace_state::is_harness_artifact_path(path)
}

/// The suite commands a run's touched source calls for: each touched file maps
/// to the nearest runner manifest that owns it, so the hold names a command a
/// model can run — `cargo test --manifest-path apps/oxagent-desktop-tauri/
/// src-tauri/Cargo.toml` — instead of an arbitrary list of `.rs` files.
/// Falls back to the discovered suite paths when no manifest owns any touched
/// file.
pub(crate) fn suite_commands_for(
    workspace: &std::path::Path,
    files_touched: &std::collections::BTreeSet<String>,
) -> Vec<String> {
    const MAX_COMMANDS: usize = 3;
    let mut commands: Vec<String> = Vec::new();
    for path in files_touched {
        if !counts_as_source_edit(path) {
            continue;
        }
        let Some(command) = owning_suite_command(workspace, path) else {
            continue;
        };
        if !commands.contains(&command) {
            commands.push(command);
        }
        if commands.len() >= MAX_COMMANDS {
            break;
        }
    }
    if commands.is_empty() {
        commands = discover_suite_files(workspace);
        commands.truncate(MAX_COMMANDS);
    }
    commands
}

/// The nearest runner manifest at or above `path`'s directory, expressed as
/// the command that runs that project's suites. Cargo manifests win over
/// `package.json` at the same level (a Rust project's npm script is usually a
/// wrapper), and the walk stops at the workspace root.
fn owning_suite_command(workspace: &std::path::Path, path: &str) -> Option<String> {
    let mut dir = std::path::Path::new(path).parent();
    while let Some(current) = dir {
        let rel = current.to_string_lossy().replace('\\', "/");
        let at_root = rel.is_empty() || rel == ".";
        let base = if at_root {
            workspace.to_path_buf()
        } else {
            workspace.join(current)
        };
        if base.join("Cargo.toml").is_file() {
            return Some(if at_root {
                "cargo test".to_string()
            } else {
                format!("cargo test --manifest-path {rel}/Cargo.toml")
            });
        }
        if base.join("package.json").is_file() {
            return Some(if at_root {
                "npm test".to_string()
            } else {
                format!("npm test (in {rel})")
            });
        }
        if at_root {
            return None;
        }
        dir = current.parent();
    }
    None
}

/// Whether an executed command line names one of the workspace's suite files.
/// The complement to [`command_runs_tests`]'s runner tokens: `python3
/// tests/verify-features.mjs` exercises a suite without the word "test" in it.
pub(crate) fn command_runs_suite_path(command_line: &str, suite_paths: &[String]) -> bool {
    if suite_paths.is_empty() {
        return false;
    }
    let lower = command_line.to_ascii_lowercase();
    suite_paths
        .iter()
        .any(|path| lower.contains(&path.to_ascii_lowercase()))
}

/// The F23 verification evidence both terminal surfaces read: whether the
/// run touched shipped source, the suite commands it should have run
/// (touched test files first, then the workspace's discovered suites), and
/// whether any executed command exercised one. The verification nudge holds
/// on it and the budget-death diagnostic reports it — one computation, so the
/// two surfaces can never disagree.
pub(crate) struct VerificationEvidence {
    pub(crate) source_edited: bool,
    /// Workspace-relative source paths this run touched, for the session
    /// coverage check.
    pub(crate) source_paths: Vec<String>,
    pub(crate) known_suites: Vec<String>,
    pub(crate) testish_executed: bool,
}

pub(crate) fn verification_evidence(
    workspace: &std::path::Path,
    files_touched: &std::collections::BTreeSet<String>,
    exec_commands: &[String],
) -> VerificationEvidence {
    let source_paths: Vec<String> = files_touched
        .iter()
        .filter(|path| counts_as_source_edit(path))
        .cloned()
        .collect();
    let source_edited = !source_paths.is_empty();
    let mut known_suites: Vec<String> = files_touched
        .iter()
        .filter(|path| is_testish_path(path))
        .cloned()
        .collect();
    for command in suite_commands_for(workspace, files_touched) {
        if !known_suites.contains(&command) {
            known_suites.push(command);
        }
    }
    let suite_paths = discover_suite_files(workspace);
    let testish_executed = exec_commands.iter().any(|command| {
        command_runs_tests(command) || command_runs_suite_path(command, &suite_paths)
    });
    VerificationEvidence {
        source_edited,
        source_paths,
        known_suites,
        testish_executed,
    }
}

/// Content hash of a workspace-relative file, `None` when it cannot be read as
/// a bounded regular file (deleted, a directory, oversized). `None` is the
/// "unknown" answer: a coverage check that cannot prove the bytes are the same
/// must not suppress the hold.
pub(crate) fn source_hash(workspace: &std::path::Path, path: &str) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    const MAX_HASHED_BYTES: u64 = 512 * 1024;
    let candidate = workspace.join(path);
    let metadata = std::fs::metadata(&candidate).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_HASHED_BYTES {
        return None;
    }
    let bytes = std::fs::read(&candidate).ok()?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    Some(hasher.finish())
}

/// Whether a suite run already recorded in this session covers the run's
/// source edits: every path it touched was hashed into the record and its
/// bytes are unchanged since. Any unreadable or edited file answers `false`,
/// so an unclear case still holds.
pub(crate) fn suites_already_verified(
    workspace: &std::path::Path,
    prior: &shared::types::SuiteEvidence,
    touched: &[String],
) -> bool {
    !prior.commands.is_empty()
        && !touched.is_empty()
        && touched.iter().all(|path| {
            prior
                .files
                .get(path)
                .is_some_and(|recorded| source_hash(workspace, path) == Some(*recorded))
        })
}

/// The session record a verified run leaves behind: the commands that ran a
/// suite plus a hash per source file it touched. `None` when the run ran no
/// suite — a run that skipped verification must not vouch for anything.
pub(crate) fn suite_evidence_from(
    workspace: &std::path::Path,
    exec_commands: &[String],
    evidence: &VerificationEvidence,
) -> Option<shared::types::SuiteEvidence> {
    if !evidence.testish_executed || evidence.source_paths.is_empty() {
        return None;
    }
    let mut record = shared::types::SuiteEvidence::default();
    for command in exec_commands {
        if command_runs_tests(command) && !record.commands.contains(command) {
            record.commands.push(command.clone());
        }
    }
    if record.commands.is_empty() {
        return None;
    }
    record.files = evidence
        .source_paths
        .iter()
        .filter_map(|path| source_hash(workspace, path).map(|hash| (path.clone(), hash)))
        .collect();
    Some(record)
}

/// Rust inline suites (e2e audit F-E2E-4b): a cargo project's unit tests
/// usually live as `#[cfg(test)]` modules inside `src/**/*.rs` — invisible
/// to the directory conventions above, which left the verification nudge
/// Permanently disarmed on Rust scaffolds (VST project carried
/// three DSP tests no discovery pass could see). Only consulted for cargo
/// projects (`Cargo.toml` at the workspace root); the walk skips build,
/// dependency, and hidden directories and is file-capped, so a miss reads
/// as silence — the same errs-toward-silence contract as the rest of the
/// gate.
fn discover_rust_inline_suites(workspace: &std::path::Path, suites: &mut Vec<String>) {
    const MAX_FILES_SCANNED: usize = 64;
    const MAX_DIRS_VISITED: usize = 128;
    const MAX_FILE_BYTES: u64 = 256 * 1024;
    if suites.len() >= 8 || !workspace.join("Cargo.toml").is_file() {
        return;
    }
    let mut scanned = 0usize;
    let mut visited = 0usize;
    let mut stack = vec![workspace.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if visited >= MAX_DIRS_VISITED || scanned >= MAX_FILES_SCANNED || suites.len() >= 8 {
            return;
        }
        visited += 1;
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if path.is_dir() {
                if name != "target" && name != "node_modules" && !name.starts_with('.') {
                    stack.push(path);
                }
                continue;
            }
            if !name.ends_with(".rs") {
                continue;
            }
            scanned += 1;
            if entry
                .metadata()
                .map(|meta| meta.len() > MAX_FILE_BYTES)
                .unwrap_or(true)
            {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(&path) else {
                continue;
            };
            if content.contains("#[cfg(test)]") || content.contains("#[test]") {
                let rel = crate::context::relative_display(workspace, &path);
                if !suites.contains(&rel) {
                    suites.push(rel);
                }
                if suites.len() >= 8 {
                    return;
                }
            }
        }
    }
}

/// Inputs to `Agent::compose_warm_prefix` — everything the request assembly
/// already resolved at its async boundary.
pub(crate) struct WarmPrefixInputs<'a> {
    pub(crate) session_id: &'a SessionId,
    pub(crate) inline_images_attached: bool,
    pub(crate) older: &'a [Message],
    pub(crate) overrides: &'a SessionOverrides,
    pub(crate) session_brief: &'a str,
    pub(crate) workspace_brief: &'a str,
}

fn join_context_sections(summary: &str, durable_facts: &str) -> String {
    match (summary.is_empty(), durable_facts.is_empty()) {
        (true, true) => String::new(),
        (false, true) => summary.to_string(),
        (true, false) => durable_facts.to_string(),
        (false, false) => format!("{summary}\n\n{durable_facts}"),
    }
}

/// Build the session brief split into its stable (pre-history objective) and
/// volatile (post-history todos/work state) halves — see
/// [`crate::context::SessionBriefParts`]. Returns the two rendered strings.
async fn session_brief_parts(
    memory: &Memory,
    session_id: &SessionId,
    user_message: &str,
) -> (String, String) {
    let parts = crate::context::build_session_brief_parts(memory, session_id, user_message).await;
    (
        parts.stable.unwrap_or_default(),
        parts.volatile.unwrap_or_default(),
    )
}

/// The content the model actually sees for a persisted message in a compiled
/// request: tool results are capped at `max_tool_output_chars` (head+tail
/// with a spool marker; the full text lives on disk in the spool), and an
/// assistant row carries the arguments of every tool call it made. Pressure
/// accounting must count this wire view, not the raw row — a single fat tool
/// output (e.g. a 500 KB command result) would otherwise read as ~125k
/// tokens and force spurious compaction every turn even though the model
/// never sees more than the capped slice.
///
/// Tool-call arguments are part of that view: `compile_history` renders them
/// for every assistant row and the provider bills their JSON. Counting only
/// content and reasoning under-measured a tool-heavy transcript by roughly a
/// third, which made the D1 prune clearance report "cleared" on a prompt that
/// was in fact over budget — skipping the summarizer and serving the whole
/// transcript (measured 687k against a real 992k on a session that had run
/// 999 prune clearances).
fn wire_view_chars(message: &Message, max_tool_output_chars: usize) -> usize {
    let content = message.content.chars().count();
    let bounded = if matches!(message.role, MessageRole::Tool) {
        content.min(max_tool_output_chars)
    } else {
        content
    };
    let tool_calls = message.tool_calls.as_deref().map_or(0, |calls| {
        calls
            .iter()
            .map(|call| {
                call.name.chars().count()
                    + serde_json::to_string(&call.arguments)
                        .map(|json| json.chars().count())
                        .unwrap_or_default()
            })
            .sum()
    });
    bounded
        + tool_calls
        + message
            .reasoning_content
            .as_deref()
            .map_or(0, |reasoning| reasoning.chars().count())
}

/// The pre-compaction prune view cap (D1 prune-before-compact): once a
/// pruned wire view of the transcript clears the compaction budget, tool
/// rows above this render through the ordinary truncation view at compile
/// time instead of being paid for by a summarizer call. Targets the fat
/// rows summarization exists to absorb (spool-served reads, explicit
/// wire-cap pins); ordinary rows already persist under it. The view's
/// marker routes the model to the spool for what it denied — same dialect
/// as every other truncation.
pub(crate) const PRUNE_COMPACT_CAP: usize = 8_000;

/// The char cap this session's compiled history renders tool rows at: the
/// wire cap, lowered (never raised) by the applied prune marker.
pub(crate) fn history_prune_cap(overrides: &SessionOverrides) -> usize {
    match overrides.compaction_pruned_cap {
        Some(cap) => overrides.max_tool_output_chars.min(cap),
        None => overrides.max_tool_output_chars,
    }
}

/// What a tool row older than the micro-compact keep-recent window renders
/// as once the tier has fired. Self-describing like every other truncation
/// marker: the model knows the row was shed and where the full text lives
/// (session history and the spool), so it can re-read through the ordinary
/// read path when a result actually matters.
pub(crate) const MICROCOMPACT_STUB: &str =
    "[old tool result cleared — full output remains in session history]";

/// `(view_tokens, pruned_rows)`: the pressure basis recomputed as if the
/// prune view were rendered — every tool row at `view_cap`, and rows older
/// than the newest `keep_recent` tool rows as the micro-compact stub. The
/// same primitive the compile renders with, so the measure and the render
/// can never disagree about what "cleared" means.
pub(crate) fn pruned_view_tokens(
    history: &[Message],
    view_cap: usize,
    keep_recent: usize,
) -> (usize, usize) {
    let tool_total = history
        .iter()
        .filter(|message| matches!(message.role, MessageRole::Tool))
        .count();
    let mut tool_seen = 0usize;
    let mut pruned_rows = 0usize;
    let chars: usize = history
        .iter()
        .map(|message| {
            if matches!(message.role, MessageRole::Tool) {
                let from_newest = tool_total - tool_seen;
                tool_seen += 1;
                if from_newest > keep_recent {
                    pruned_rows += 1;
                    return MICROCOMPACT_STUB.chars().count()
                        + message
                            .reasoning_content
                            .as_deref()
                            .map_or(0, |reasoning| reasoning.chars().count());
                }
                if message.content.chars().count() > view_cap {
                    // The keep-recent window keeps the row verbatim-shaped
                    // but still renders it at the view cap (D1) — a shed is
                    // a shed for the relief decision.
                    pruned_rows += 1;
                }
            }
            wire_view_chars(message, view_cap)
        })
        .sum();
    (chars.div_ceil(4), pruned_rows)
}

fn estimated_context_tokens(
    older: &[Message],
    retained_tail: &[Message],
    max_tool_output_chars: usize,
) -> usize {
    // Persisted history is text-only (image attachments degrade to text
    // placeholders after the turn they were sent — see `context.rs`), so the
    // chars/4 estimate (shared::tokens::estimate_text_tokens) is accurate
    // here; tool rows are bounded to their wire-truncated view first (see
    // `wire_view_chars`).
    older
        .iter()
        .chain(retained_tail)
        .map(|message| wire_view_chars(message, max_tool_output_chars).div_ceil(4))
        .sum()
}

/// Use ordinary assistant text so adapters that disallow reasoning replay
/// still get the notes. Cap their combined size to about an eighth of the
/// configured context window (the same rough four-bytes/token estimate).
fn output_guard_notes(reasoning: &str, content: &str, window_tokens: usize) -> ChatMessage {
    let allowance = window_tokens / 2;
    let reasoning_allowance = allowance - content.len().min(allowance / 2);
    let notes = bounded_output_notes(reasoning, reasoning_allowance);
    let answer = bounded_output_notes(content, allowance - notes.len());
    ChatMessage::text(
        "assistant",
        format!("[OxLoop retained notes from an incomplete response]\nPlanning notes:\n{notes}\nPartial answer:\n{answer}"),
    )
}

fn bounded_output_notes(text: &str, limit: usize) -> std::borrow::Cow<'_, str> {
    const GAP: &str = "\n[notes shortened to fit context]\n";
    if text.len() <= limit {
        return text.into();
    }
    if limit <= GAP.len() {
        return text[..text.floor_char_boundary(limit)].into();
    }
    let available = limit - GAP.len();
    let head = text.floor_char_boundary(available / 2);
    let tail = text.ceil_char_boundary(text.len() - (available - head));
    format!("{}{GAP}{}", &text[..head], &text[tail..]).into()
}

/// How many times a turn that ended with empty content is re-prompted
/// before the run is persisted as an LLM error.
pub(crate) const MAX_EMPTY_FINAL_RETRIES: u8 = 2;
/// The n-th empty-final retry sleeps n × this many millis.
const EMPTY_RESPONSE_BACKOFF_MS: u64 = 500;
/// Floor for calling an answer-less turn a reasoning SPIRAL rather than an
/// ordinary reasoning-model nap. A reasoning turn that bills a thousand tokens
/// and says nothing is normal; one that bills this many and says nothing
/// streamed for minutes with the whole completion budget spent thinking.
const REASONING_RUNAWAY_MIN_TOKENS: u64 = 16_384;
/// Share of the completion budget that must be reasoning, as a fraction:
/// 9/10. Well under 10/10 because providers round their own detail counts,
/// and above 1/2 so a turn that answered badly is never mistaken for a turn
/// that only thought.
const REASONING_RUNAWAY_SHARE: (u64, u64) = (9, 10);
const REASONING_NOTES_PREFIX: &str = "[OxLoop retained reasoning from a closed turn]";
/// The most backoffs a spiral retry waits. The n-th spiral sleeps
/// `500ms × n` like the empty ladder, but a run that spirals thirty times
/// must not sit four minutes between attempts.
const REASONING_RUNAWAY_BACKOFF_MAX_STEPS: u8 = 4;

/// The reasoning-token spend of a turn that thought its whole output budget
/// away, or `None` for every other shape.
///
/// The signature: no answer text, no tool call, and provider-reported
/// reasoning that is essentially all of the completion budget. That is not a
/// provider hiccup and not an over-long answer — the model spiralled, and
/// without naming it the turn reads as "the agent did nothing": no transcript
/// row, no artifact, only a usage event nobody reads (live 2026-12-06: a
/// `deepseek-flash` cell at `reasoning_effort = max` burned 65,536 reasoning
/// tokens twice on a creative build task, wrote nothing, and scored 0).
pub(crate) fn reasoning_runaway_tokens(turn: &turn_source::ModelTurn) -> Option<u64> {
    if !turn.content.trim().is_empty() || !turn.tool_calls.is_empty() {
        return None;
    }
    let reasoning = turn.usage.reasoning_tokens?;
    if reasoning < REASONING_RUNAWAY_MIN_TOKENS {
        return None;
    }
    let completion = u64::try_from(turn.usage.completion_tokens).unwrap_or(u64::MAX);
    let (num, den) = REASONING_RUNAWAY_SHARE;
    (reasoning.saturating_mul(den) >= completion.saturating_mul(num)).then_some(reasoning)
}

/// Length stops, guard-limited turns, and local providers can supply useful
/// reasoning even without a terminal usage chunk.
fn has_incomplete_reasoning(turn: &turn_source::ModelTurn, local: bool) -> bool {
    turn.content.trim().is_empty()
        && turn.tool_calls.is_empty()
        && (local || turn.text_truncated || turn.finish_reason.as_deref() == Some("length"))
        && turn
            .reasoning_content
            .as_deref()
            .is_some_and(|notes| !notes.trim().is_empty())
}

/// The terminal message for an exhausted empty-response ladder. The spiral
/// shape never reaches it: a reasoning-only turn is a model stall with its own
/// retry path, and the run's own budgets end it, never a provider verdict.
fn empty_final_failure_message(attempts: u8) -> String {
    format!("Provider returned an empty response after {attempts} retries")
}

/// What the empty-response ladder decided for one turn: re-prompt, or the
/// ladder is exhausted and the caller carries on with the run already
/// persisted as an LLM error.
pub(crate) enum EmptyFinalOutcome {
    RetryTurn,
    Exhausted,
}

/// Everything the empty-response ladder reads: the turn, the iteration it
/// retries, the run's request identity, and the mutable state its two paths
/// — re-prompt, and exhausted-persist — each move.
pub(crate) struct EmptyFinalInput<'a> {
    pub(crate) response: &'a mut crate::turn_source::ModelTurn,
    pub(crate) iteration: usize,
    pub(crate) request: &'a PromptRunRequest<'a>,
    pub(crate) holds: &'a mut HoldState,
    pub(crate) trajectory: &'a mut TrajectoryRecord,
    pub(crate) llm_messages: &'a mut Vec<ChatMessage>,
    pub(crate) emitter: &'a crate::activity::ActivityEmitter,
}

impl Agent {
    /// Handle a turn that produced no tool call and no usable answer. A
    /// reasoning-only turn re-prompts on its own path and is never terminal —
    /// the run's iteration budget and turn deadline bound it, never a provider
    /// verdict. A genuinely empty provider response re-prompts within
    /// `MAX_EMPTY_FINAL_RETRIES`, and once that bound is spent the run is
    /// persisted as an LLM error rather than handing the user a blank answer.
    /// Every attempt keeps its billed turn on the trajectory.
    pub(crate) async fn handle_empty_final_response(
        &self,
        input: EmptyFinalInput<'_>,
    ) -> Result<EmptyFinalOutcome> {
        let EmptyFinalInput {
            response,
            iteration,
            request,
            holds,
            trajectory,
            llm_messages,
            emitter,
        } = input;
        let reasoning = response.reasoning_content.as_deref().unwrap_or_default();
        let local = self.llm.provider_type() == llm_providers::ProviderType::Local;
        if reasoning_runaway_tokens(response).is_some() || has_incomplete_reasoning(response, local)
        {
            let attempt = holds.reasoning_runaway_turns.saturating_add(1);
            let reasoning_tokens = response.usage.reasoning_tokens;
            holds.reasoning_runaway_turns = attempt;
            holds.reasoning_runaway_tokens = holds
                .reasoning_runaway_tokens
                .saturating_add(reasoning_tokens.unwrap_or_default());
            trajectory
                .steps
                .push(empty_response_step(iteration, response));
            self.persist_agent_run_audit(trajectory, AuditPersistMode::Checkpoint)
                .await;
            tokio::time::sleep(std::time::Duration::from_millis(
                EMPTY_RESPONSE_BACKOFF_MS
                    * u64::from(attempt.min(REASONING_RUNAWAY_BACKOFF_MAX_STEPS)),
            ))
            .await;

            // Keep a single bounded set of notes on the same model's prompt,
            // not in the transcript or a recovery Consult request. If a later
            // response supplies no new notes, keep the last available ones.
            let has_notes = !reasoning.trim().is_empty();
            llm_messages.retain(|message| match message.role.as_str() {
                "system" => !message
                    .content
                    .text_content()
                    .starts_with(crate::prompts::REASONING_CONTINUATION_PREFIX),
                "assistant" if has_notes => !message
                    .content
                    .text_content()
                    .starts_with(REASONING_NOTES_PREFIX),
                _ => true,
            });
            if has_notes {
                let allowance = self.config.agent.loop_config.context_window_tokens / 2;
                let notes = bounded_output_notes(reasoning, allowance);
                llm_messages.push(ChatMessage::text(
                    "assistant",
                    format!("{REASONING_NOTES_PREFIX}\n{notes}"),
                ));
            }
            llm_messages.push(ChatMessage::text(
                "system",
                crate::prompts::reasoning_runaway_nudge(reasoning_tokens, attempt),
            ));
            self.push_oxloop_event(
                request.session_id,
                OxLoopEvent::new(
                    "oxloop.reasoning_runaway.retry",
                    Some(iteration),
                    "Continuing after a reasoning-only turn",
                )
                .with_payload(serde_json::json!({
                    "reasoning_tokens": reasoning_tokens,
                    "completion_tokens": response.usage.completion_tokens,
                    "attempt": attempt,
                    "retained_new_notes": has_notes,
                })),
            )
            .await;
            return Ok(EmptyFinalOutcome::RetryTurn);
        }

        if response.content.trim().is_empty() && holds.empty_final_retries < MAX_EMPTY_FINAL_RETRIES
        {
            holds.empty_final_retries += 1;
            // The empty turn still billed tokens — keep it on the
            // trajectory so the paid reasoning survives the audit even if
            // retries exhaust (a run can lose two ~1k-token
            // reasoning-only turns entirely).
            trajectory
                .steps
                .push(empty_response_step(iteration, response));
            self.persist_agent_run_audit(trajectory, AuditPersistMode::Checkpoint)
                .await;
            // Brief escalating backoff: transient provider empties
            // (rate-limit shoulders, truncated streams) get breathing
            // room before the re-send hammers the same window.
            tokio::time::sleep(std::time::Duration::from_millis(
                EMPTY_RESPONSE_BACKOFF_MS.saturating_mul(u64::from(holds.empty_final_retries)),
            ))
            .await;
            let empty_after_tool = trajectory
                .steps
                .iter()
                .any(|step| !step.tool_results.is_empty());
            self.apply_recovery_route(
                request,
                llm_messages,
                if empty_after_tool {
                    shared::recovery::RecoveryEvent::EmptyAfterTool
                } else {
                    shared::recovery::RecoveryEvent::EmptyResponse
                },
                holds.empty_final_retries,
                &[],
                Some("The provider returned an empty response.".to_string()),
                Some(iteration),
            )
            .await?;
            self.push_oxloop_event(
                request.session_id,
                OxLoopEvent::new(
                    "oxloop.empty_response.retry",
                    Some(iteration),
                    "Retrying after empty response following tool output",
                ),
            )
            .await;
            return Ok(EmptyFinalOutcome::RetryTurn);
        }

        // A provider that returns an empty `stop` response is not a
        // successful turn. Falling through to the completed branch would
        // persist a blank assistant message and leave the user with no
        // reply and no actionable error. Retries above cover transient
        // empties; once exhausted, persist the run as an LLM error and
        // surface it.
        if response.content.trim().is_empty() {
            let error = Error::Llm(empty_final_failure_message(holds.empty_final_retries));
            // The empty turn still billed tokens — keep it on the
            // trajectory so the paid reasoning survives the audit even
            // if retries exhaust (the helper's final persist picks it
            // up).
            trajectory
                .steps
                .push(empty_response_step(iteration, response));
            // The ladder is the bound: name its spend in the thread and in the
            // `provider_unhealthy` notice, so the operator reads "2 of 2, 0
            // left" instead of a bare empty-response error with no next step.
            self.attach_provider_failure_hint(
                request.session_id,
                iteration,
                &error,
                request.route_context.as_ref(),
                Some(crate::provider_health::RetryBudget {
                    spent: holds.empty_final_retries,
                    limit: MAX_EMPTY_FINAL_RETRIES,
                }),
            )
            .await;
            let reasoning = response.reasoning_content.take();
            return Err(self
                .fail_run_with_llm_error(
                    request.session_id,
                    emitter,
                    trajectory,
                    iteration,
                    "oxloop.empty_response.failed",
                    "Provider returned an empty response after retries",
                    reasoning,
                    error,
                )
                .await);
        }
        Ok(EmptyFinalOutcome::Exhausted)
    }
}

impl Agent {
    /// Close out a completed turn: move the response's fields out once, record
    /// the final trajectory step, update the live run row and emit the
    /// terminal event, persist the answer, and close the run.
    pub(crate) async fn finalize_completed_turn(
        &self,
        response: crate::turn_source::ModelTurn,
        iteration: usize,
        request: &PromptRunRequest<'_>,
        emitter: &crate::activity::ActivityEmitter,
        trajectory: &mut TrajectoryRecord,
        final_response: &mut AgentResponse,
    ) -> Result<()> {
        // This branch ends in `break`, so `response` is dead after it —
        // move its fields out once and reuse them instead of cloning.
        let content = response.content.clone();
        let finish_reason = response.finish_reason.clone();
        let reasoning_content = response.reasoning_content.clone();
        let reasoning_ms = response.reasoning_ms;
        let stream_timing = response.stream_timing;
        let prompt_tokens = response.usage.prompt_tokens;
        let completion_tokens = response.usage.completion_tokens;
        let total_tokens = response.usage.total_tokens;
        let started_at = Utc::now();
        let final_step = TrajectoryStep {
            iteration,
            llm_content: content.clone(),
            finish_reason: finish_reason.clone(),
            tool_calls: Vec::new(),
            tool_results: Vec::new(),
            tool_timings: Vec::new(),
            started_at,
            finished_at: Some(started_at),
            llm_reasoning: reasoning_content.clone(),
            prompt_tokens,
            completion_tokens,
            total_tokens,
            reasoning_tokens: response.usage.reasoning_tokens,
            reasoning_tokens_estimate: estimate_visible_reasoning_tokens(
                reasoning_content.as_deref(),
            ),
            usage_source: response.usage.total_tokens_source.as_str().to_string(),
            provider_attempts: response.usage.provider_attempts,
            raw_usage: response.usage.raw_usage.clone(),
            stream_open_ms: stream_timing.open_ms,
            first_token_ms: stream_timing.first_token_ms,
            stream_decode_ms: stream_timing.decode_ms,
            reasoning_decode_ms: stream_timing.reasoning_decode_ms,
            content_decode_ms: stream_timing.content_decode_ms,
        };
        self.update_oxloop_run(request.session_id, |run| {
            run.steps.push(AgentStep {
                iteration,
                llm_content: content.clone(),
                finish_reason: finish_reason.clone(),
                tool_calls: Vec::new(),
                tool_results: Vec::new(),
                started_at,
                finished_at: Some(started_at),
                llm_reasoning: reasoning_content.clone(),
            });
        })
        .await;
        self.push_oxloop_event(
            request.session_id,
            OxLoopEvent::new(
                "oxloop.response.final",
                Some(iteration),
                "Model produced final response",
            ),
        )
        .await;
        trajectory.steps.push(final_step);

        if let Some(message_id) = self
            .memory
            .append_message(
                request.session_id,
                Message {
                    id: None,
                    role: MessageRole::Assistant,
                    content: content.clone(),
                    timestamp: Utc::now(),
                    tool_calls: None,
                    tool_results: None,
                    attachments: Vec::new(),
                    tool_call_id: None,
                    reasoning_content: reasoning_content.clone(),
                    reasoning_ms,
                    model: Some(self.llm.model().to_string()),
                    held: false,
                    origin: None,
                },
            )
            .await
        {
            emitter.emit(AgentActivity::TranscriptCommitted {
                message_id,
                tool_call_id: None,
            });
        }

        *final_response = AgentResponse {
            content: content.clone(),
            tool_calls: None,
            tokens_used: Some(total_tokens),
            reasoning_content: reasoning_content.clone(),
            files_changed: None,
            commits: None,
            budget_unverified_suites: None,
        };
        trajectory.status = RunStatus::Completed.as_str().to_string();
        trajectory.final_response = Some(content.clone());
        trajectory.final_reasoning = reasoning_content.clone();
        trajectory.finished_at = Some(Utc::now());
        // `content` is moved into the final consumer here (the emitter) —
        // it's the last owned use after the step, Message, final_response,
        // and trajectory clones above. Saves one full `content` clone per
        // final-response iteration (the model's response text).
        emitter.emit(AgentActivity::RunCompleted {
            status: RunStatus::Completed.as_str().to_string(),
            content,
            reasoning: reasoning_content,
            error: None,
        });
        self.finish_oxloop_run(request.session_id, RunStatus::Completed)
            .await;
        Ok(())
    }
}

impl Agent {
    fn with_tools(
        config: Arc<config::Config>,
        llm: Arc<dyn LLMProvider>,
        memory: Arc<Store>,
        tools: crate::tool_kernel::ToolKernel,
        shadow_decision: Option<Arc<dyn shared::decisions::DecisionProvider>>,
    ) -> Self {
        Self {
            max_iterations: Arc::new(AtomicUsize::new(config.agent.loop_config.max_turns)),
            config,
            llm,
            memory,
            tools,
            cancellations: Arc::new(RwLock::new(HashMap::new())),
            active_runs: Arc::new(RwLock::new(HashMap::new())),
            oxloop_event_sink: Arc::new(RwLock::new(None)),
            shared_activity_sink: Arc::new(RwLock::new(None)),
            shadow_decision,
            runtime_approved_command_prefixes: Arc::new(RwLock::new(HashMap::new())),
            compaction_cache: Arc::new(RwLock::new(HashMap::new())),
            inflight_summaries: Arc::new(RwLock::new(HashSet::new())),
            summary_overflow_refusals: Arc::new(RwLock::new(HashMap::new())),
            cached_prefix_tokens: Arc::new(RwLock::new(HashMap::new())),
            usage_projection: Arc::new(RwLock::new(HashMap::new())),
            live_prompts: Arc::new(RwLock::new(HashMap::new())),
            process_jobs: Arc::new(RwLock::new(HashMap::new())),
            summary_latency: Default::default(),
        }
    }

    /// Test-support constructor backed by a fresh immutable builtin catalog.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn new(
        config: Arc<config::Config>,
        llm: Arc<dyn LLMProvider>,
        memory: Arc<Store>,
    ) -> Result<Self> {
        let catalog = tools::ToolCatalogBuilder::new()
            .register_builtins(&config.tools)
            .build();
        Self::new_with_catalog(config, llm, memory, catalog, None).await
    }

    /// Construct an agent with the immutable tool catalog pinned by its
    /// runtime generation.
    pub async fn new_with_catalog(
        config: Arc<config::Config>,
        llm: Arc<dyn LLMProvider>,
        memory: Arc<Store>,
        catalog: tools::ToolCatalog,
        shadow_decision: Option<Arc<dyn shared::decisions::DecisionProvider>>,
    ) -> Result<Self> {
        Ok(Self::with_tools(
            config,
            llm,
            memory,
            crate::tool_kernel::ToolKernel::new(catalog),
            shadow_decision,
        ))
    }

    pub async fn set_oxloop_event_sink(&self, sink: Option<OxLoopEventSink>) {
        *self.oxloop_event_sink.write().await = sink;
    }

    /// The provider copy one run's requests go out on: the pool's shared
    /// provider scoped to this session's prompt-cache identity. Sessions run
    /// concurrently through one profile, so the shared provider is never
    /// mutated — each run gets its own scoped copy. Providers whose cache
    /// matches on the prefix itself (every non-OpenAI endpoint) return
    /// `None` and keep sharing theirs, so their requests do not change.
    pub(crate) fn llm_for_session(&self, session_id: &SessionId) -> Arc<dyn LLMProvider> {
        self.llm
            .scoped_for_prompt_cache(&session_id.to_string())
            .unwrap_or_else(|| Arc::clone(&self.llm))
    }

    /// Share `host`'s live-event sink slot rather than starting empty.
    ///
    /// A run that builds its own scoped agent for one turn (a benchmark cell)
    /// persists every `oxloop.*` frame whether or not a sink is bound, but only
    /// a bound sink publishes them to the bus — and the fleet installs its sink
    /// on the long-lived agents alone. Sharing the slot is what makes a watched
    /// cell stream; it also picks up a sink bound after the scope was built.
    pub(crate) fn share_oxloop_event_sink(&mut self, host: &Agent) {
        self.oxloop_event_sink = Arc::clone(&host.oxloop_event_sink);
    }

    /// Bind the fallback activity sink (normal callers pass one per run).
    pub async fn set_activity_sink(&self, sink: Option<crate::activity::ActivitySink>) {
        *self.shared_activity_sink.write().await = sink;
    }

    /// Share `host`'s fallback activity sink slot rather than starting empty —
    /// the activity counterpart of [`Self::share_oxloop_event_sink`]. Without
    /// it a benchmark cell runs on a no-op sink: its provider stream is
    /// consumed exactly like chat, but every liveness frame (including
    /// `StreamWaiting` while the provider has not sent a byte) is dropped, so
    /// the surface watching the cell cannot tell a slow model from a dead one.
    pub(crate) fn share_activity_sink(&mut self, host: &Agent) {
        self.shared_activity_sink = Arc::clone(&host.shared_activity_sink);
    }

    /// The bound fallback sink, or `None` when nothing is bound.
    pub(crate) async fn shared_activity_sink(&self) -> Option<crate::activity::ActivitySink> {
        self.shared_activity_sink.read().await.clone()
    }

    /// This provider turn's spend at the resolved price (`[cost]` override →
    /// catalog). `None` = the model is unpriced — every surface renders that
    /// as absence (the line omits `$`), never a zero. Cached/miss follow the
    /// breakdown-coverage rule: unreported splits charge at the input rate
    /// (the estimate's documented upper bound).
    pub(crate) fn usage_estimated_cost(&self, usage: &llm_providers::TokenUsage) -> Option<f64> {
        self.config.cost.resolve(self.llm.model()).map(|pricing| {
            pricing.estimate_cost(
                usage.prompt_tokens,
                usage.completion_tokens,
                usage.cached_input_tokens.unwrap_or(0) as usize,
                if usage.cache_breakdown_reported() {
                    usage.cache_miss_tokens.unwrap_or(0) as usize
                } else {
                    0
                },
            )
        })
    }

    pub async fn cancel_session(&self, session_id: &SessionId) -> bool {
        self.cancellations
            .read()
            .await
            .get(session_id)
            .map(|flag| {
                flag.store(true, Ordering::SeqCst);
                true
            })
            .unwrap_or(false)
    }

    pub async fn active_run(&self, session_id: &SessionId) -> Option<RunState> {
        self.active_runs.read().await.get(session_id).cloned()
    }

    /// The poll-shaped view of the live run — mapped under the read lock so
    /// `?detail=false` polls never clone the run's history Vecs (F-DP-22).
    pub async fn active_run_light(&self, session_id: &SessionId) -> Option<ActiveRunLight> {
        self.active_runs
            .read()
            .await
            .get(session_id)
            .map(ActiveRunLight::from_run)
    }

    /// Boolean existence check for a live run — the same map `active_run`
    /// reads, without cloning the whole `RunState` (~600 KB late-run) for
    /// callers that only need the predicate (the gateway's followup waiter
    /// polls it at 2 Hz).
    pub async fn has_active_run(&self, session_id: &SessionId) -> bool {
        self.active_runs.read().await.contains_key(session_id)
    }

    /// The audit persist's fragments of the live run — mapped events plus the
    /// command approvals — extracted under the read lock. The audit needs only
    /// these two fields; cloning the whole `RunState` (growing `events` +
    /// `steps`, ~600 KB late-run) per persist made every checkpoint pay for
    /// the run's entire history.
    pub(crate) async fn active_run_audit_fragments(
        &self,
        session_id: &SessionId,
    ) -> Option<(Vec<AgentRunEventRecord>, Vec<AgentCommandApproval>)> {
        self.active_runs.read().await.get(session_id).map(|run| {
            (
                run.events
                    .iter()
                    .map(|event| event_to_record(&run.run_id, &run.session_id, event))
                    .collect(),
                run.command_approvals.clone(),
            )
        })
    }

    /// Record an "always allow" command-prefix grant for this agent instance
    /// . Separate from `resolve_command_approval`'s
    /// one-shot `approved_prefix`, which must be a *tightened* prefix of the
    /// approved command; a session grant is derived server-side from the
    /// command (`arity_prefix`) and is deliberately broader than it. The
    /// durable session-scoped copy lives in RuntimeServices; this list gives
    /// the *current* run immediate visibility (re-read per tool call).
    pub async fn remember_approved_prefix(&self, session_id: &str, prefix: String) {
        let mut grants = self.runtime_approved_command_prefixes.write().await;
        let prefixes = grants.entry(session_id.to_string()).or_default();
        if !prefixes.iter().any(|existing| existing == &prefix) {
            prefixes.push(prefix);
        }
    }

    pub async fn clear_approved_prefixes(&self, session_id: &str) {
        self.runtime_approved_command_prefixes
            .write()
            .await
            .remove(session_id);
    }

    pub async fn resolve_command_approval(
        &self,
        session_id: &SessionId,
        approval_id: &str,
        approved: bool,
        resolved_by: Option<String>,
        approved_prefix: Option<String>,
        answer: Option<String>,
    ) -> Result<Option<AgentCommandApproval>> {
        if !approved
            && approved_prefix
                .as_ref()
                .is_some_and(|value| !value.trim().is_empty())
        {
            return Err(Error::Agent(
                "Cannot approve a command prefix while denying approval".to_string(),
            ));
        }
        // Validate an approved prefix against the approval's command by
        // reading the pending row straight from the DB (not from in-memory run
        // state). This keeps the check correct when the approval was requested
        // by a different process — and it is the only option for the service
        // layer, which has no run state at all.
        if let Some(prefix) = approved_prefix
            .as_ref()
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
        {
            let Some(existing) = self
                .memory
                .read_agent_command_approval(session_id, approval_id)
                .await?
            else {
                return Ok(None);
            };
            if !prefix_matches_command(prefix, &existing.command) {
                return Err(Error::Agent(format!(
                    "Approved prefix '{prefix}' does not match command '{}'",
                    existing.command
                )));
            }
        }
        let status = if approved {
            AgentCommandApprovalStatus::Approved
        } else {
            AgentCommandApprovalStatus::Denied
        };
        let Some(mut resolved) = self
            .memory
            .resolve_agent_command_approval(session_id, approval_id, status, resolved_by)
            .await?
        else {
            return Ok(None);
        };
        if approved {
            if let Some(prefix) = approved_prefix
                .as_ref()
                .map(|value| value.trim())
                .filter(|value| !value.is_empty())
            {
                self.remember_approved_prefix(session_id, prefix.to_string())
                    .await;
            }
        }
        // Gateway-audit P9: the operator's free-text answer to a `question`
        // approval is payload data, not the actor field — it merges into the
        // row's structured `arguments_json` ("answer" key) while
        // `resolved_by` keeps the actor label the route passed. The durable
        // row is rewritten so the audit surface reads the answer from the
        // same slot the pending question payload lives in, and the broker's
        // polled row hands the answer straight back to the question tool.
        if let Some(answer) = answer.as_deref() {
            resolved.set_answer(answer);
            self.memory
                .upsert_agent_command_approval(resolved.clone())
                .await?;
        }

        let event = OxLoopEvent::new(
            "command.approval_resolved",
            None,
            format!(
                "Command approval {}",
                if approved { "approved" } else { "denied" }
            ),
        )
        .with_payload(serde_json::json!({
            "session_id": session_id,
            "run_id": resolved.run_id,
            "approval_id": resolved.id,
            "tool_call_id": resolved.tool_call_id,
            "tool_name": resolved.tool_name,
            "command": resolved.command,
            "approved": approved,
            "status": resolved.status,
            "approved_prefix": approved_prefix,
            "answer": answer,
        }));
        let snapshot = {
            let mut active_runs = self.active_runs.write().await;
            active_runs.get_mut(session_id).map(|run| {
                if let Some(existing) = run
                    .command_approvals
                    .iter_mut()
                    .find(|approval| approval.id == resolved.id)
                {
                    *existing = resolved.clone();
                }
                run.events.push(event.clone());
                RunSnapshot::from_run(run)
            })
        };
        // The durable event rides the resolved row's run_id, never the
        // resolver's active-run state: the fleet resolves through whichever
        // agent instance wins the row flip, and that instance rarely hosts
        // the blocked run. The in-memory snapshot update and the live sink
        // stay host-bound — only the hosting runner has that state.
        let rowid = self
            .memory
            .record_agent_run_event(event_to_record(&resolved.run_id, session_id, &event))
            .await?;
        if let Some(snapshot) = snapshot {
            if let Some(sink) = self.oxloop_event_sink.read().await.clone() {
                sink(snapshot, event, Some(rowid));
            }
        }
        // No in-process wakeup here: the broker polls the approval row, so a
        // resolution from any process (this one, the CLI, the desktop UI)
        // wakes the blocked task within one poll interval.
        Ok(Some(resolved))
    }

    /// Fire the configured post-run hook for a terminal trajectory.
    /// Best-effort: hook failures are logged by the runner, never returned.
    async fn fire_post_run_hook(&self, trajectory: &TrajectoryRecord) {
        let config = Arc::clone(&self.config);
        let workspace = self.session_workspace(&trajectory.session_id).await;
        let session_id = trajectory.session_id.clone();
        let run_id = trajectory.run_id.clone();
        let status = trajectory.status.clone();
        let total_tokens = trajectory.total_tokens;
        if let Err(error) = tools::run_post_run_hook(
            config,
            &workspace,
            &session_id,
            &run_id,
            &status,
            total_tokens,
        )
        .await
        {
            warn!(session = %session_id, run = %run_id, ?error, "Post-run hook setup failed");
        }
    }

    async fn finalize_cancelled_run(
        &self,
        request: &PromptRunRequest<'_>,
        trajectory: &mut TrajectoryRecord,
        final_response: &mut AgentResponse,
        emitter: &crate::activity::ActivityEmitter,
        reason: String,
    ) {
        // The transcript note is prose, never a failure card: the client
        // stamps a persisted assistant row matching
        // /^(LLM error|Agent error|Provider error):/ as a failed run, so a
        // Display-rendered error ("Agent error: Run cancelled while waiting
        // for the model" — the mid-model-call cancel path) must shed its
        // display prefix before the note is composed. `trajectory.error` and
        // the RunCompleted payload below keep the full Display string — the
        // prefix belongs to diagnostics, not to persisted content.
        let prose = reason
            .strip_prefix("Agent error: ")
            .or_else(|| reason.strip_prefix("LLM error: "))
            .or_else(|| reason.strip_prefix("Provider error: "))
            .unwrap_or(&reason);
        let message = prose.strip_prefix("Run ").unwrap_or(prose);
        let message = message
            .chars()
            .next()
            .map(|first| format!("{}{}", first.to_uppercase(), &message[first.len_utf8()..]))
            .unwrap_or_default();
        // The note the NEXT run reads as the transcript tail. A bare cancel
        // line left the interrupted task looking like the session's most
        // recent open thread, and the next run adopted it instead of the new
        // Message (H1 drift) — state plainly that the task was
        // abandoned so the thread reads as resolved.
        final_response.content = format!(
            "{message}. The task in progress was NOT completed — treat it as abandoned and work on the user's next message instead of resuming it."
        );
        final_response.tool_calls = None;
        final_response.tokens_used = None;
        final_response.reasoning_content = None;
        self.memory
            .append_message(
                request.session_id,
                Message::assistant(final_response.content.clone()),
            )
            .await;
        trajectory.status = RunStatus::Cancelled.as_str().to_string();
        trajectory.error = Some(reason.clone());
        trajectory.final_response = Some(final_response.content.clone());
        trajectory.final_reasoning = None;
        trajectory.finished_at = Some(Utc::now());
        emitter.emit(AgentActivity::RunCompleted {
            status: RunStatus::Cancelled.as_str().to_string(),
            content: final_response.content.clone(),
            reasoning: None,
            error: Some(reason),
        });
        self.finish_oxloop_run(request.session_id, RunStatus::Cancelled)
            .await;
    }

    /// Run the shared OxLoop reasoning body over a [`TurnSource`]. Both the
    /// non-streaming (`WholeTurn`) and streaming (`StreamingTurn`) entry points
    /// delegate here; they differ only in how a model turn is fetched, which is
    /// exactly what `turn_source` abstracts. Everything else — iteration budget,
    /// cancellation, tool dispatch, empty-response retry, malformed-argument
    /// retry, final-answer persistence, max-iterations terminal, trajectory +
    /// audit — is written once.
    ///
    /// Returns the final assistant response and the full trajectory. Chat
    /// streaming callers map this to the response alone; the benchmark cell
    /// entry keeps the trajectory so the operator's post-run hook still fires.
    pub(crate) async fn run_reasoning_loop(
        &self,
        request: PromptRunRequest<'_>,
        prepared: PreparedPrompt,
        emitter: crate::activity::ActivityEmitter,
        run_label: &str,
        build_turn_source: impl FnOnce(
            &Arc<AtomicBool>,
            &crate::activity::ActivityEmitter,
        ) -> Box<dyn turn_source::TurnSource>,
    ) -> Result<(AgentResponse, TrajectoryRecord)> {
        let cancellation = Arc::new(AtomicBool::new(false));
        self.cancellations
            .write()
            .await
            .insert(request.session_id.clone(), Arc::clone(&cancellation));
        let mut trajectory = TrajectoryRecord::new(
            request.session_id.clone(),
            request.channel,
            request.user_id,
            request.user_message,
            self.llm.model(),
            request.route_context.clone(),
        );
        // The durable thinking audit: what the run's provider would emit right
        // now (resolved style + effective level, session override included via
        // the scoped provider). Lands on the run row and the flight receipt.
        if let Some(state) = self.llm.thinking_state() {
            trajectory.thinking_style = Some(state.style.as_str().to_string());
            trajectory.reasoning_effort = state.effort.map(|effort| effort.as_str().to_string());
        }
        if let Some(bindings) = request.bindings.as_ref() {
            trajectory.run_id = bindings.run_id.clone();
        }
        let PreparedPrompt {
            llm_messages: initial_llm_messages,
            tool_schemas,
            workspace_action_expected,
            mut usage,
            stable_workspace_brief,
            injected_instruction_paths,
            vision_only,
            compacted: run_start_compacted,
            slices,
        } = prepared;
        // The wire surface is shared as an `Arc` slice: the per-iteration
        // "clone" under `stable_tool_surface` is a refcount bump, never a
        // deep copy of the JSON-Schema values.
        let initial_tool_schemas: std::sync::Arc<[ToolSchema]> = tool_schemas.into();
        // The run's first-build section sizes + tool-surface bytes
        // ride the trajectory into the run row — the durable per-run answer
        // to "which sections were large and how big was the wire surface".
        // First build wins: the prefix-stable contract makes that build the
        // run's shape for the whole run.
        if trajectory.prompt_section_sizes.is_empty() {
            trajectory.prompt_section_sizes = usage.brief_sections.clone();
            trajectory.tool_surface_bytes = serde_json::to_vec(initial_tool_schemas.as_ref())
                .ok()
                .map(|bytes| bytes.len());
        }
        // The run-start stable brief, replayed verbatim by both mid-run prompt
        // rebuilds (overflow recovery + `compact_context`) so a rebuild shifts
        // only the summarized history — never the pre-history sections.
        let frozen_stable_brief =
            (!stable_workspace_brief.is_empty()).then_some(stable_workspace_brief.as_str());
        // On-demand nested-instruction bookkeeping (agents.md "closest file
        // wins"): every instruction file the run-start brief already injected
        // is exempt from mid-run injection, and the budget caps how many
        // DEEPER files a workspace tour can pull in over the whole run. The
        // content-hash baseline captured here is what lets the boundary tell
        // "already served, unchanged" from "the run edited it" — the latter
        // earns a refresh injection (dsh refreshes instructions after edits).
        let mut injected_instructions: HashSet<PathBuf> = HashSet::new();
        // The clock the on-demand injector compares an instruction file's
        // timestamp against: any untracked AGENTS.md written after this instant
        // is unreviewed content, not operator instruction.
        let run_started = std::time::SystemTime::now();
        let mut injected_instruction_hashes: std::collections::HashMap<PathBuf, u64> =
            std::collections::HashMap::new();
        for path in injected_instruction_paths {
            match tokio::fs::read_to_string(&path).await {
                Ok(content) => {
                    injected_instruction_hashes.insert(
                        path.clone(),
                        crate::runner::support::instruction_file_hash(&content),
                    );
                }
                Err(error) => tracing::debug!(
                    ?error,
                    path = %path.display(),
                    "seed instruction hash read failed; refresh detection off for this file"
                ),
            }
            injected_instructions.insert(path);
        }
        let mut ondemand_instruction_budget = MAX_ONDEMAND_INSTRUCTION_FILES;
        // A new run must not serve the previous run's frame before its own
        // first iteration publishes one.
        self.clear_live_prompt(request.session_id).await;
        self.start_oxloop_run(&trajectory, &usage).await;
        // The run-start context build compacts before the run record exists
        // (see `Context::compacted`); lift its flag now so the run-start
        // pressure frame — and the "compressed history" toast it drives —
        // stays honest about a compaction that already happened.
        if run_start_compacted {
            self.update_oxloop_run(request.session_id, |run| run.compacted = true)
                .await;
        }
        let session_id = request.session_id.clone();
        // Resolve the per-session generation overrides once for the loop so the
        // per-tool-call truncation below reads a resolved value without a
        // metadata lookup each iteration. Mirrors the resolve in prepare_prompt.
        let mut loop_overrides = self.session_overrides(&session_id).await;
        // The resolved loop posture (session override → config → built-in
        // default) — the tier map's input once gates consult their tiers.
        debug!(
            posture = ?loop_overrides.loop_posture,
            "Loop posture resolved for the run"
        );
        // Goal-driven runs are autonomous: plan mode never
        // arms, whatever the session override says — a plan-approval gate would
        // park the drain's loop on the operator. Same derivation as the
        // PromptBuildRequest sites, so prompt, surface, and gate agree.
        let goal_run = request.channel == shared::goal::GOAL_CHANNEL;
        loop_overrides.goal_autonomous = goal_run;
        // Thread the delegation roster from this run's swarm binding when
        // the family rides the wire (the pill's On, a launch stamp, or a
        // full domain table): the armed-roster prompt line and the
        // delegation nudge both key off it, so an unarmed run carries
        // nothing. Resolved live per run (the Crews rule) — never metadata.
        let delegation_admitted = swarm_gate_admits(
            "grug_agent",
            loop_overrides.swarm_tools,
            loop_overrides.grug_surface,
            !self.config.agent.loop_config.domain_tools_on_demand,
        );
        if delegation_admitted {
            if let Some(swarm) = request
                .bindings
                .as_ref()
                .and_then(|bindings| bindings.swarm.as_ref())
            {
                loop_overrides.delegation_roster = swarm.run_context().worker_profiles.clone();
                loop_overrides.delegation_worker_slots = swarm.run_context().worker_count;
            }
        }
        // Plan mode is read from the loop overrides but tracked as a mutable
        // local: the plan-approval gate flips it to `false` on approval (after
        // clearing the session-metadata override) so the rest of the run —
        // schema selection, the execute_tool reject, the system prompt — sees
        // the full tool surface without re-reading metadata each iteration.
        let mut plan_mode = loop_overrides.plan_mode && !goal_run;
        let run_id = trajectory.run_id.clone();
        // If this future never reaches a terminal cleanup site — an early `?`
        // propagation, or the driving future dropped at an await point (a
        // disconnected inline caller, a task abort) — the guard removes the
        // active-run registration and cancellation flag instead of leaving the
        // session 409ing "a run is already active" with nothing to stop
        // . Defused at the normal tail below.
        let active_run_guard = self.arm_active_run_guard(request.session_id, &run_id);
        // Re-stamp the emitter with the correct session/run id (not known when
        // the emitter was constructed). Shares the same sink + sequence counter.
        let emitter = emitter.bind_run(Arc::from(session_id.as_str()), Arc::from(run_id.as_str()));
        // Build the turn source now that the cancellation flag exists AND the
        // emitter is re-stamped with the real run id, so the streaming impl
        // emits ContentDelta/ReasoningDelta on the correctly-stamped channel.
        let turn_source = build_turn_source(&cancellation, &emitter);
        emitter.emit(AgentActivity::RunStarted {
            label: run_label.to_string(),
        });
        // The original user message (text + image parts) as prepared, captured
        // before the loop mutates `llm_messages`. Overflow recovery and
        // `compact_context` rebuild the prompt from it — the tail of the live
        // messages can be a tool result or a system nudge, which must never be
        // re-framed as the user turn.
        let original_user_message = initial_llm_messages.last().cloned();
        let mut llm_messages = initial_llm_messages;
        // The run's tool-surface cost (the wire `tools` field — frozen for the
        // run under `stable_tool_surface`). The heuristic pressure sites below
        // (iteration-boundary meter, anchor sampling, exhausted fallback) add
        // this constant to the message-surface estimate so every surface prices
        // the SAME request: the run-start frame and GET /context count tool
        // schemas in their totals, so a messages-only iteration estimate read
        // ~9k low with the built-in catalog and the meter visibly DIPPED below
        // its own run-start frame as the turn grew.
        let mut tool_surface_tokens = usage.tool_schemas.estimated_tokens;
        let mut start_telemetry =
            OxLoopTelemetry::from_usage(&self.config, &usage, loop_overrides.compression_threshold);
        // Auto-compaction at run start, on the SAME basis the live meter, the
        // pressure nudges, and the exhausted fallback read — the
        // provider-anchored projection (`usage.projected_total_tokens`), not
        // the raw chars/4 heuristic. The two bases diverge on dense
        // transcripts (code + reasoning tokenizes well below 4 chars/token):
        // Starcraft-clone read ~335k on the raw estimate while the
        // provider billed ~500k, so the raw-only trigger never fired while the
        // nudges declared the context full — the model was told to wrap up at
        // half the real window and no compaction ever ran. One compaction
        // pass, then a prompt rebuild so this run starts on the compacted
        // context. `build_context`'s raw comparison remains only for sessions
        // with no usage anchor yet (a genuine first turn), where the
        // projection is unavailable.
        {
            let projected = usage
                .projected_total_tokens
                .unwrap_or(usage.total_estimated_tokens);
            let baseline = self
                .cached_prefix_tokens
                .read()
                .await
                .get(request.session_id)
                .copied();
            let scope_tokens = crate::context::scope_tokens(
                projected,
                baseline,
                self.config.agent.loop_config.token_limit_scope,
            );
            // Only when compaction can actually shed anything: a session whose
            // retained window alone covers the budget (tiny window, or a tool
            // surface larger than the budget) cannot be relieved by
            // summarizing, and re-writing a checkpoint every run would re-key
            // the provider's cache for nothing. `compact_session_context`
            // would no-op anyway; skipping here keeps the event log honest.
            let can_shed = self
                .memory
                .history_length(request.session_id)
                .await
                .saturating_sub(self.config.agent.loop_config.protect_last_n)
                > 0;
            if can_shed && scope_tokens >= start_telemetry.context_budget_tokens {
                match self
                    .compact_session_context(
                        request.session_id,
                        memory::CompactionReason::AutoPressure,
                        &loop_overrides,
                    )
                    .await
                {
                    Ok(()) => {
                        match self
                            .rebuild_prompt_after_compaction(
                                &request,
                                original_user_message.clone(),
                                frozen_stable_brief,
                            )
                            .await
                        {
                            Ok(rebuilt) => {
                                llm_messages = rebuilt.llm_messages;
                                usage = rebuilt.usage;
                                start_telemetry = OxLoopTelemetry::from_usage(
                                    &self.config,
                                    &usage,
                                    loop_overrides.compression_threshold,
                                );
                                tool_surface_tokens = usage.tool_schemas.estimated_tokens;
                            }
                            Err(error) => {
                                warn!(
                                    error = %error,
                                    session = %request.session_id,
                                    "run-start auto-compaction prompt rebuild failed; continuing with the current prompt"
                                );
                            }
                        }
                        let after = usage
                            .projected_total_tokens
                            .unwrap_or(usage.total_estimated_tokens);
                        self.push_oxloop_event(
                            request.session_id,
                            OxLoopEvent::new(
                                "oxloop.compaction.auto",
                                Some(0),
                                "Run-start auto-compaction: provider-anchored estimate reached the compression budget",
                            )
                            .with_payload(serde_json::json!({
                                "projected_tokens": projected,
                                "post_compaction_projected_tokens": after,
                                // Cache accounting. A run-start compaction
                                // rewrites the opening, so every token from the
                                // summary down re-bills at the miss rate —
                                // `rekey_tokens` is what it costs, `shed_tokens`
                                // what it saves. The pair makes a compaction that
                                // moved context for less than it re-keyed visible
                                // on the ledger instead of invisible.
                                "shed_tokens": projected.saturating_sub(after),
                                "rekey_tokens": after,
                            })),
                        )
                        .await;
                    }
                    Err(error) => {
                        warn!(
                            error = %error,
                            session = %request.session_id,
                            "run-start auto-compaction failed; continuing without compaction"
                        );
                    }
                }
            }
        }
        self.log_context_usage(&usage);
        // Emit the initial context-pressure snapshot so the UI can render a
        // live meter from the first frame. Re-emitted at each iteration boundary
        // below so the meter tracks pressure as the turn grows. The numbers
        // mirror the WS `OXLOOP_EVENT` telemetry — one source of truth. The
        // `compressed` flag reads the run record: a compaction that landed
        // before this frame (the run-start build or the auto-compaction
        // above) is one the operator should hear about; a compaction from an
        // earlier run is not.
        let run_compacted = self.run_compacted(&session_id).await;
        emit_context_pressure(&emitter, &start_telemetry, run_compacted);
        // The durable start-of-run pressure snapshot — history's t0 point.
        // Later iteration boundaries persist only level transitions (the
        // trajectory carries the last level), so the curve stays small.
        {
            let level = pressure_level(start_telemetry.context_pressure);
            trajectory.last_pressure_level = Some(level);
            self.push_oxloop_event(
                &trajectory.session_id,
                OxLoopEvent::new(
                    "oxloop.context.pressure",
                    None,
                    format!(
                        "context pressure {} ({:.0}%)",
                        pressure_level_name(level),
                        start_telemetry.context_pressure * 100.0
                    ),
                )
                .with_payload(serde_json::json!({
                    "level": pressure_level_name(level),
                    "level_index": level,
                    "pressure": start_telemetry.context_pressure,
                    "estimated_tokens": start_telemetry.estimated_prompt_tokens,
                    "budget_tokens": start_telemetry.context_budget_tokens,
                    "window_tokens": start_telemetry.context_window_tokens,
                    // Same per-run flag as the live frame above.
                    "compressed": run_compacted,
                })),
            )
            .await;
        }
        // The whole tool surface is withheld on this run, so a model that
        // tries to work anyway burns every call on "No tools are registered
        // for this run." rejections. Persisting the why here makes a
        // tool-less run diagnosable from the event log instead of from the
        // model's prose.
        if vision_only {
            self.push_oxloop_event(
                &trajectory.session_id,
                OxLoopEvent::new(
                    "oxloop.tools.vision_only",
                    None,
                    "Run is a pure-vision image turn: the tool surface is withheld (this benchmark task's allow_tools_on_image_turns is off)"
                        .to_string(),
                ),
            )
            .await;
        }

        let mut budget = IterationBudget::new(self.max_iterations.load(Ordering::Relaxed));
        let mut final_response = AgentResponse {
            content: String::new(),
            tool_calls: None,
            tokens_used: None,
            reasoning_content: None,
            files_changed: None,
            commits: None,
            budget_unverified_suites: None,
        };
        // Workspace-relative paths this run's patch tools changed (from the
        // `changed_paths` key successful patch results carry). Reported on the
        // final response so the user can see what the run actually touched —
        // the honest counterweight to a confident wrong-task answer
        // .
        let mut files_touched: std::collections::BTreeSet<String> = Default::default();
        // `process_exec` command lines this run executed: the
        // verification nudge fires only when none of them ran tests, so the
        // run that did exercise a suite is never nagged.
        let mut exec_commands: Vec<String> = Vec::new();
        // Commits the run landed (from the `commit` key successful `git
        // commit` exec results stamp). Reported beside files_changed so a
        // Landing is a first-class transcript fact.
        let mut commits_landed: Vec<String> = Vec::new();

        // Per-run gate bookkeeping (retry budgets, thrash tripwires, one-shot
        // hold flags) lives in `holds` — see `runner::holds::HoldState`. The
        // caps below stay here beside the gate sites that enforce them.
        // Arm the run clock the hold state serves: the pressure nudges read
        // `run_started.elapsed()` so the model sees how long it has been
        // working (dsh `time-context` ships elapsed time for the same
        // reason). Never serialized — elapsed is meaningless across a
        // resume.
        let mut holds = HoldState {
            run_started: Some(std::time::Instant::now()),
            ..Default::default()
        };
        // The four re-send budgets (see docs/runtime-contracts.md § hold
        // family for the table): a re-send that ALTERS the request (recovery
        // route + escalating backoff) earns two attempts; a blind re-send of
        // an identical request gets one — enough for a transient transport
        // hiccup, not enough to multiply a degenerate failure.
        const MAX_OUTPUT_GUARD_RETRIES: u8 = 2;
        // The empty-final recovery also appends corrective nudge text and
        // backs off (EMPTY_RESPONSE_BACKOFF_MS × attempt), so it sits in the
        // alter-the-request tier.
        // Broad inspection thrash is different from an identical-call repeat:
        // a model can keep reading adjacent files or line ranges forever while
        // every individual call is new. Use the normal run budget for healthy
        // discovery by default; an optional inspection cap can be configured
        // for constrained deployments.
        let inspection_grace_started = std::time::Instant::now();
        let inspection_nudge_after = self.config.agent.loop_config.inspection_nudge_after.max(1);
        let inspection_repeat_nudge_after = self
            .config
            .agent
            .loop_config
            .inspection_repeat_nudge_after
            .max(1);
        let inspection_max_turns = self.config.agent.loop_config.inspection_max_turns;
        // Request-prefix fingerprint (the production twin of the byte-identity
        // tests): the previous iteration's section hashes, compared before each
        // provider call. Any change beyond a pure append emits one durable
        // `oxloop.prefix.changed` event naming the moved section, so a hit-rate
        // drop in the aggregates is attributable to a specific mutation instead
        // of being discovered on the invoice.
        let mut previous_prefix: Option<prefix_fingerprint::PrefixFingerprint> = None;
        // Budget checkpoints fire at most twice per run (back third, last
        // turns); the flags live here because a restart extends `granted` but
        // must not re-announce a checkpoint the model already read.
        let mut budget_notes = BudgetNotes::default();

        // Tool schemas and the derived allowlist are identical every iteration;
        // compute them once before the loop instead of deep-cloning the schema
        // set (each schema carries a full JSON-Schema `parameters` Value) and
        // rebuilding the HashSet on every turn.
        let allowed_tool_names = initial_tool_schemas
            .iter()
            .map(|tool| tool.name.clone())
            .collect::<HashSet<_>>();
        while let Some(iteration) = budget.next() {
            // Budget checkpoints: a run that learns its ceiling only when it
            // dies spends its last turns the way it spent its first. Two notes
            // ride the tail once each — as the run enters its last third, and
            // again in the last handful of turns — appended after the live
            // tool group so they never split an assistant's tool calls from
            // their results (a strict OpenAI-compatible provider rejects the
            // whole request when a non-tool row lands inside the group) and
            // the cached prefix never shifts. Never posture-gated: the budget
            // and its reconcile turn outrank the nudge dials.
            if let Some(note) = budget_checkpoint_note(&budget, &mut budget_notes) {
                emitter.emit(AgentActivity::Status {
                    phase: "budget".to_string(),
                    message: note.clone(),
                });
                llm_messages.push(ChatMessage::text("system", note));
            }
            let prepared = {
                let mut iteration_context = IterationContext {
                    request: &request,
                    iteration,
                    llm_messages: &mut llm_messages,
                    holds: &mut holds,
                    trajectory: &mut trajectory,
                    final_response: &mut final_response,
                    emitter: &emitter,
                    cancellation: &cancellation,
                    initial_tool_schemas: &initial_tool_schemas,
                    allowed_tool_names: &allowed_tool_names,
                    plan_mode,
                    start_telemetry: &start_telemetry,
                    tool_surface_tokens,
                    previous_prefix: &mut previous_prefix,
                    inspection_nudge_after,
                    inspection_repeat_nudge_after,
                    inspection_max_turns,
                    posture: loop_overrides.loop_posture,
                    loop_overrides: &loop_overrides,
                    original_user_message: original_user_message.clone(),
                    frozen_stable_brief,
                    prompt_slices: &slices,
                    run_start_usage: &usage,
                };
                self.prepare_iteration(&mut iteration_context).await
            };
            let (request_tool_schemas, request_allowed_tool_names, requested_tool_choice) =
                match prepared {
                    PreparedIteration::Cancelled => break,
                    PreparedIteration::Skipped => continue,
                    PreparedIteration::Ready {
                        request_tool_schemas,
                        request_allowed_tool_names,
                        requested_tool_choice,
                    } => (
                        request_tool_schemas,
                        request_allowed_tool_names,
                        requested_tool_choice,
                    ),
                };
            // The provider call and its whole recovery ladder — cancellation,
            // context-overflow compaction, malformed tool arguments, and the
            // transient retry — as one named phase, so the orchestrator reads
            // as: prepare, fetch, account, branch.
            emitter.begin_transcript_attempt();
            let mut provider_call = ProviderCallContext {
                request: &request,
                iteration,
                llm_messages: &mut llm_messages,
                holds: &mut holds,
                budget: &mut budget,
                cancellation: &cancellation,
                trajectory: &mut trajectory,
                final_response: &mut final_response,
                emitter: &emitter,
            };
            let mut response = match self
                .fetch_model_turn(
                    &mut provider_call,
                    turn_source.as_ref(),
                    &request_tool_schemas,
                    requested_tool_choice,
                    original_user_message.clone(),
                    frozen_stable_brief,
                )
                .await?
            {
                ProviderCallOutcome::Turn(turn) => *turn,
                ProviderCallOutcome::RetryTurn => continue,
                ProviderCallOutcome::Cancelled => break,
            };

            if cancellation.load(Ordering::SeqCst)
                || request
                    .bindings
                    .as_ref()
                    .is_some_and(|bindings| bindings.cancellation.is_cancelled())
            {
                self.finalize_cancelled_run(
                    &request,
                    &mut trajectory,
                    &mut final_response,
                    &emitter,
                    "Run cancelled during the model call".to_string(),
                )
                .await;
                break;
            }

            // The turn-accounting phase: record the completed turn before
            // any recovery branch can `continue` or fail.
            let mut accounting = TurnAccountingContext {
                request: &request,
                iteration,
                llm_messages: &llm_messages,
                holds: &mut holds,
                trajectory: &mut trajectory,
                emitter: &emitter,
                tool_surface_tokens,
            };
            self.capture_turn_usage(&mut accounting, &response).await;
            self.note_provider_retries(&accounting, &response).await;
            self.watch_request_shrink(&mut accounting, &response).await;
            self.emit_usage_mirror(&accounting, &response);
            self.watch_reasoning_degeneration(&mut accounting, &response)
                .await;

            // ModelTurn carries tool_calls as a Vec (not Option), so take it
            // directly; a non-empty vector means the model requested tool calls.
            let mut tool_calls = std::mem::take(&mut response.tool_calls);
            if tool_calls.is_empty() && !response.text_truncated {
                // Leaked-markup recovery: some hosts
                // return the model's tool calls as inline tool-call markup in
                // `content` instead of the structured field — OpenCode go
                // serving omen-alpha delivered two glob calls as unbalanced
                // inline tags. The markup cannot execute, so the run nudged
                // once and then honored the next markup-only turn as a final
                // answer: the thread silently stopped with zero work and no
                // error. Recovered calls join the structured path below;
                // markup that yields no call is held once with a syntax
                // nudge, and a second markup-only turn fails the run loudly
                // instead of completing quietly. The gate is the serving
                // provider profile's `recover_leaked_tool_calls` opt-in —
                // recovery is an accommodation for specific leak-prone
                // hosts, read off the provider that served this response so
                // failover scopes it per attempt.
                if !self.llm.recover_leaked_tool_calls() {
                    // Leave the markup in `content` untouched: the turn is
                    // honored as prose, exactly the pre-recovery behavior.
                } else {
                    match crate::text_tool_calls::recover(&response.content) {
                        crate::text_tool_calls::TextToolCallRecovery::Absent => {}
                        crate::text_tool_calls::TextToolCallRecovery::Recovered {
                            calls,
                            prose,
                        } => {
                            let recovered = shape_recovered_tool_calls(
                                &calls,
                                &request_tool_schemas,
                                iteration,
                            );
                            if recovered.is_empty() {
                                response.content = prose.clone();
                                match self
                                    .handle_leaked_markup_without_calls(
                                        request.session_id,
                                        &mut llm_messages,
                                        response.reasoning_content.clone(),
                                        response.reasoning_ms,
                                        prose,
                                        iteration,
                                        &mut holds.leaked_markup_nudge_fired,
                                        &emitter,
                                        &mut trajectory,
                                    )
                                    .await?
                                {
                                    LeakedMarkupDisposition::Held => continue,
                                    LeakedMarkupDisposition::SubstantiveProse => {}
                                }
                            } else {
                                self.push_oxloop_event(
                                    request.session_id,
                                    OxLoopEvent::new(
                                        "oxloop.tool_calls.recovered_from_text",
                                        Some(iteration),
                                        format!(
                                            "Recovered {} tool call(s) from leaked text markup",
                                            recovered.len()
                                        ),
                                    ),
                                )
                                .await;
                                response.content = prose;
                                tool_calls = recovered;
                            }
                        }
                        crate::text_tool_calls::TextToolCallRecovery::Malformed { prose } => {
                            response.content = prose.clone();
                            match self
                                .handle_leaked_markup_without_calls(
                                    request.session_id,
                                    &mut llm_messages,
                                    response.reasoning_content.clone(),
                                    response.reasoning_ms,
                                    prose,
                                    iteration,
                                    &mut holds.leaked_markup_nudge_fired,
                                    &emitter,
                                    &mut trajectory,
                                )
                                .await?
                            {
                                LeakedMarkupDisposition::Held => continue,
                                LeakedMarkupDisposition::SubstantiveProse => {}
                            }
                        }
                    }
                }
            }
            if response.text_truncated {
                let retained_cap = shared::output_guard::effective_text_cap(
                    self.config.agent.loop_config.turn_text_char_cap,
                );
                let (guard, cap) = response
                    .stream_cap_bytes
                    .map_or(("retained turn text", retained_cap), |cap| {
                        ("provider stream", cap)
                    });
                self.push_oxloop_event(
                    request.session_id,
                    OxLoopEvent::new(
                        "oxloop.output_guard.truncated",
                        Some(iteration),
                        format!("Bounded provider output at the {cap}-byte {guard} limit"),
                    )
                    .with_payload(serde_json::json!({"cap_bytes": cap, "guard": guard})),
                )
                .await;
                if tool_calls.is_empty() && !has_incomplete_reasoning(&response, false) {
                    if holds.output_guard_retries >= MAX_OUTPUT_GUARD_RETRIES
                        || budget.remaining() == Some(0)
                    {
                        let message = format!(
                            "Provider output exceeded the {cap}-byte {guard} limit without a complete answer or tool call; stopping after {} of {MAX_OUTPUT_GUARD_RETRIES} salvage rounds ({}).",
                            holds.output_guard_retries,
                            if holds.output_guard_retries >= MAX_OUTPUT_GUARD_RETRIES {
                                "salvage allowance exhausted"
                            } else {
                                "no model turns left"
                            },
                        );
                        return Err(self
                            .fail_run_with_llm_error(
                                request.session_id,
                                &emitter,
                                &mut trajectory,
                                iteration,
                                "oxloop.output_guard.failed",
                                &message,
                                None,
                                Error::Llm(message.clone()),
                            )
                            .await);
                    }
                    holds.output_guard_retries += 1;
                    let reasoning = response.reasoning_content.as_deref().unwrap_or_default();
                    let content = &response.content;
                    // Keep the notes on the same model's request, not in the
                    // transcript or in a Consult request. Reserve most of a
                    // small window for the existing prompt and continuation.
                    let window = self.config.agent.loop_config.context_window_tokens;
                    llm_messages.push(output_guard_notes(reasoning, content, window));
                    llm_messages.push(ChatMessage::text(
                        "system",
                        "The previous response reached the host output limit. Continue from the previous assistant notes without restarting or restating the plan. If the task needs a tool and it is available, emit the next tool call now; otherwise finish with a concise answer.",
                    ));
                    self.apply_recovery_route(
                        &request,
                        &mut llm_messages,
                        shared::recovery::RecoveryEvent::OutputGuard,
                        holds.output_guard_retries,
                        &[],
                        Some(format!(
                            "The previous response reached the {cap}-byte {guard} limit."
                        )),
                        Some(iteration),
                    )
                    .await?;
                    self.push_oxloop_event(
                        request.session_id,
                        OxLoopEvent::new(
                            "oxloop.output_guard.salvaged",
                            Some(iteration),
                            "Continuing from bounded reasoning and answer after the output guard",
                        )
                        .with_payload(serde_json::json!({
                            "cap_bytes": cap,
                            "guard": guard,
                            "reasoning_bytes": reasoning.len(),
                            "answer_bytes": content.len(),
                            "round": holds.output_guard_retries,
                        })),
                    )
                    .await;
                    self.push_oxloop_event(
                        request.session_id,
                        OxLoopEvent::new(
                            "oxloop.output_guard.retry",
                            Some(iteration),
                            format!("Scheduling output-guard continuation {} of {MAX_OUTPUT_GUARD_RETRIES}", holds.output_guard_retries),
                        ),
                    )
                    .await;
                    continue;
                }
            }
            if !tool_calls.is_empty() {
                let mut branch_context = ToolBranchContext {
                    request: &request,
                    iteration,
                    llm_messages: &mut llm_messages,
                    holds: &mut holds,
                    trajectory: &mut trajectory,
                    emitter: &emitter,
                    plan_mode,
                    original_user_message: &original_user_message,
                    frozen_stable_brief,
                    request_allowed_tool_names: &request_allowed_tool_names,
                    loop_overrides: &loop_overrides,
                    files_touched: &mut files_touched,
                    exec_commands: &mut exec_commands,
                    commits_landed: &mut commits_landed,
                    injected_instructions: &mut injected_instructions,
                    injected_instruction_hashes: &mut injected_instruction_hashes,
                    ondemand_instruction_budget: &mut ondemand_instruction_budget,
                    run_started,
                    inspection_nudge_after,
                    inspection_repeat_nudge_after,
                    inspection_grace_started,
                    posture: loop_overrides.loop_posture,
                };
                if let Err(error) = self
                    .process_tool_branch(&mut branch_context, tool_calls, response)
                    .await
                {
                    // A cancel that lands mid-tool-call surfaces here as the
                    // tool's own error ("Run cancelled during the … tool
                    // call"). Finalize that cancel instead of propagating the
                    // error: an error return skips every terminal site, and
                    // the active-run guard's drop then writes the durable row
                    // as `interrupted (await-point drop)` while a swarm child
                    // stopped by `swarm_steer stop` lands `failed`, not
                    // `cancelled`.
                    let cancelled = cancellation.load(Ordering::SeqCst)
                        || request
                            .bindings
                            .as_ref()
                            .is_some_and(|bindings| bindings.cancellation.is_cancelled());
                    if !cancelled {
                        return Err(error);
                    }
                    self.finalize_cancelled_run(
                        &request,
                        &mut trajectory,
                        &mut final_response,
                        &emitter,
                        "Run cancelled during tool execution".to_string(),
                    )
                    .await;
                    break;
                }
                continue;
            }

            match self
                .handle_empty_final_response(EmptyFinalInput {
                    response: &mut response,
                    iteration,
                    request: &request,
                    holds: &mut holds,
                    trajectory: &mut trajectory,
                    llm_messages: &mut llm_messages,
                    emitter: &emitter,
                })
                .await?
            {
                EmptyFinalOutcome::RetryTurn => continue,
                EmptyFinalOutcome::Exhausted => {}
            }
            // The declared final-answer pipeline (`final_gates`): eight
            // ordered gates decide whether this prose is the run's answer
            // or a held checkpoint. Ordering is data; the load-bearing
            // pairs are pinned by test. A held answer continues the loop.
            let mut final_answer_context = FinalAnswerContext {
                request: &request,
                emitter: &emitter,
                holds: &mut holds,
                plan_mode: &mut plan_mode,
                budget: &mut budget,
                allowed_tool_names: &allowed_tool_names,
                files_touched: &files_touched,
                exec_commands: &exec_commands,
                workspace_action_expected,
                start_telemetry: &start_telemetry,
                tool_surface_tokens,
                iteration,
                run_id: run_id.as_str(),
                loop_config: &self.config.agent.loop_config,
                enter_plan_mode_on_wire: self.enter_plan_mode_on_wire(&loop_overrides),
                posture: loop_overrides.loop_posture,
            };
            let held = self
                .evaluate_final_answer(&mut final_answer_context, &mut response, &mut llm_messages)
                .await?;
            if held {
                continue;
            }

            debug!("Agent produced final response");

            self.finalize_completed_turn(
                response,
                iteration,
                &request,
                &emitter,
                &mut trajectory,
                &mut final_response,
            )
            .await?;
            break;
        }

        emitter.begin_transcript_attempt();
        self.post_loop_audit(
            &request,
            turn_source.as_ref(),
            &mut llm_messages,
            &budget,
            &emitter,
            &mut trajectory,
            &mut final_response,
            &files_touched,
            &exec_commands,
        )
        .await?;
        // A run that exercised a suite vouches for the exact bytes it touched:
        // record the commands and per-file hashes so a follow-up send in this
        // session is not held to re-run the same green suite.
        let evidence_workspace = self.session_workspace(request.session_id).await;
        let evidence = verification_evidence(&evidence_workspace, &files_touched, &exec_commands);
        self.record_suite_evidence(
            request.session_id,
            &evidence_workspace,
            &exec_commands,
            &evidence,
        )
        .await;
        self.clear_oxloop_run(request.session_id).await;
        active_run_guard.defuse();
        // Attach the run's actually-changed files (empty = nothing was
        // edited) right before returning, so every terminal shape —
        // completed, max-iterations, cancelled — carries the honest list.
        if !files_touched.is_empty() {
            let mut paths: Vec<String> = files_touched.into_iter().collect();
            paths.sort();
            paths.truncate(MAX_FILES_CHANGED_REPORTED);
            final_response.files_changed = Some(paths);
        }
        if !commits_landed.is_empty() {
            commits_landed.truncate(MAX_FILES_CHANGED_REPORTED);
            final_response.commits = Some(commits_landed);
        }
        let total_tools_used: usize = trajectory.steps.iter().map(|s| s.tool_calls.len()).sum();
        debug!(
            tokens = final_response.tokens_used,
            total_tools_used = total_tools_used,
            "Agent completed"
        );
        Ok((final_response, trajectory))
    }
}

#[cfg(test)]
mod tests;
