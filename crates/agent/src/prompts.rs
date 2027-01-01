//! Base OxAgent preamble and assembled-prompt preview.
//!
//! This module owns the *static, customizable* parts of the agent's system
//! prompt:
//!   - [`base_preamble`] — the static identity + rules portion of the built-in
//!     OxAgent prompt (everything except the dynamic tool list). Extracting it
//!     lets [`preview_system_prompt`] show what the final system prompt will
//!     look like before a run.
//!
//! The named preset catalog (default, software-engineer, …) lives in one
//! place: `memory::prompt_assets::BUILTIN_PROMPT_ASSETS`, which seeds the
//! durable SQLite catalog profiles select from.
//!
//! What this module deliberately does **not** own: the dynamic tool list and
//! the per-turn context sections (session brief, workspace brief, history
//! summary). Those are assembled at turn time in `runner::prepare_prompt`. The
//! preview here is a faithful representation of the *static* prompt only; it
//! notes where the dynamic pieces slot in.

use serde::Serialize;

pub(crate) const TOOL_LIST_PLACEHOLDER: &str = "{tool list is inserted here at run time}";
const COMPACT_BASE_PROMPT: &str = include_str!("../../../prompts/oxagent-compact.md");
const FULL_BASE_PROMPT: &str = include_str!("../../../prompts/oxagent-full.md");

pub(crate) const CONTEXT_WARN: &str = include_str!("../../../prompts/oxloop-context-warn.md");
pub(crate) const CONTEXT_EXHAUSTED: &str =
    include_str!("../../../prompts/oxloop-context-exhausted.md");
pub(crate) const CONTEXT_CRITICAL: &str =
    include_str!("../../../prompts/oxloop-context-critical.md");

/// Verification nudge: injected once when a run claims a final
/// answer while having edited source files but never executed the workspace's
/// existing test suites. `{suites}` is replaced with up to three suite paths.
pub(crate) const VERIFICATION_NUDGE: &str =
    include_str!("../../../prompts/oxloop-verification-nudge.md");

/// Narration nudge: injected once when a zero-work run
/// (no tool calls, no changes) ends on a mid-thought "here's what I'm about to
/// do" narration as if it were a final answer.
pub(crate) const NARRATION_NUDGE: &str = include_str!("../../../prompts/oxloop-narration-nudge.md");

/// Post-approval execution nudge: injected once when
/// the plan approval already fired this run and the first post-approval answer
/// carries no tool work — the "may I begin?" re-ask shape.
pub(crate) const PLAN_EXECUTION_NUDGE: &str =
    include_str!("../../../prompts/oxloop-plan-execution-nudge.md");

/// Leaked-markup nudge: injected once when a response
/// carried tool calls as inline tool-call markup that could not be executed.
pub(crate) const TOOL_MARKUP_NUDGE: &str =
    include_str!("../../../prompts/oxloop-tool-markup-nudge.md");

/// Task anchor: a static line injected after history on long
/// threads, where the transcript itself is the drift vector — the model
/// re-reads an earlier turn and answers THAT task confidently instead of the
/// newest request. Post-history placement is cache-safe: it appends after the
/// compiled history and never shifts the cached prefix.
pub(crate) const TASK_ANCHOR: &str =
    "Task anchor: earlier transcript turns are completed history — reference only. \
     Respond to the newest user request below. Do not resume an earlier task, and \
     treat an assistant offer the user never accepted as closed unless the new \
     message revives it.";

/// Budget checkpoint, back half: the run still has room, so the note is about
/// AIM, not panic. Measured need — a local model spent 60 of 119 turns building
/// script extractors to "verify" a page and never learned it was running out;
/// the cap arrived as a reconcile turn after the useful turns were gone.
pub(crate) const BUDGET_CHECKPOINT_MID: &str =
    "Budget checkpoint: {remaining} of {cap} turns left. Aim the rest at the \
     deliverable — write the thing you owe now, then verify it once. Stop \
     exploring, and do not build your own verification scaffolding.";

/// Budget checkpoint, final turns: unambiguous, and it names the honest exit so
/// a model low on runway reports instead of narrating.
pub(crate) const BUDGET_CHECKPOINT_LATE: &str =
    "Budget checkpoint: {remaining} turns left of {cap}. Stop adding scope. \
     Finish the file you owe, run the one check that answers whether it works, \
     and say plainly what is done and what is not.";

/// The content of the synthetic tool result injected after an interrupted
/// run's unanswered tool call (tool-outcome-unknown
/// semantics): the model is told the outcome is unknown
/// and to verify state instead of assuming the call never ran.
pub(crate) const OUTCOME_UNKNOWN_RESULT: &str =
    include_str!("../../../prompts/oxloop-resume-outcome-unknown.md");

/// One-line note appended to the compaction summary when a run serves a
/// context checkpoint: the
/// model is in a summarized window and must not expect verbatim recall of
/// earlier messages — re-read the source instead of guessing.
pub(crate) const COMPACTED_WINDOW_NOTE: &str =
    "Note: this session's earlier context was compacted; messages before the \
     summary above are not verbatim. If you need a detail the summary omits, \
     re-read the source file rather than guessing.";

/// [`COMPACTED_WINDOW_NOTE`] plus the checkpoint id, so the operator can
/// cross-reference the durable checkpoint row.
pub(crate) fn compacted_window_note(checkpoint_id: &str) -> String {
    format!("{COMPACTED_WINDOW_NOTE}\n(Compaction checkpoint: {checkpoint_id})")
}
pub(crate) const PLANNING_NUDGE: &str = include_str!("../../../prompts/oxloop-planning.md");
/// The work arm's variant: same checklist ask, written for a run that is
/// already mid-flight without an objective pinned.
pub(crate) const PLANNING_NUDGE_MIDRUN: &str =
    include_str!("../../../prompts/oxloop-planning-midrun.md");
pub(crate) const INSPECTION_BLOCKED_NUDGE: &str =
    include_str!("../../../prompts/oxloop-inspection-blocked.md");
pub(crate) const INSPECTION_BLOCKED_RESULT: &str =
    include_str!("../../../prompts/oxloop-inspection-blocked-result.md");
pub(crate) const TOOL_USE_CONTRACT: &str = include_str!("../../../prompts/oxloop-tool-contract.md");
/// The tool-index body a pure-vision run renders in place of the tool list.
/// The wire carries no tools on such a run (a scored benchmark task whose
/// persisted `allow_tools_on_image_turns` column is 0, with an image
/// attached), and an index that still named tools sent the model calling them
/// into "No tools are registered for this run." rejections; the notice is the
/// model-visible half of keeping the index in step with the wire.
pub(crate) const VISION_ONLY_TOOL_INDEX: &str = "None this turn: this benchmark task is a pure-vision run with tools withheld, so no tools are callable. Respond from the image and the text alone.";
/// Always-on safety guardrails, pushed as their own `system` message (never
/// persona or base text): the custom-prompt path fully replaces the built-in
/// preamble, and the injection/secrets/security rules must survive any
/// override. Static text at a fixed slot — before the conditional autonomy
/// line, so a mid-session override toggle cannot shift this message and
/// re-bill the cached prefix.
pub(crate) const GUARDRAILS: &str = include_str!("../../../prompts/guardrails.md");
/// Tool-required hold: injected once when a workspace-action task's first
/// response is prose with no tool call. The soft half of the
/// `required_for_workspace_tasks` contract (the wire is never constrained);
/// the prose is preserved in front of the model and the next reply is
/// honored, so a misclassified ask costs one nudge, never a lost answer.
pub(crate) const TOOL_REQUIRED_NUDGE: &str =
    include_str!("../../../prompts/oxloop-tool-required-nudge.md");
pub(crate) const CONSULT_COMPACT: &str = include_str!("../../../prompts/oxloop-consult-compact.md");
pub(crate) const CONSULT_FULL: &str = include_str!("../../../prompts/oxloop-consult-full.md");
/// Prepended to the system prompt when plan mode is active (`oxagent.plan_mode`
/// per-session override). Tells the model it is read-only until it presents a
/// plan for approval. See `runner.rs` `build_*_system_prompt`.
pub(crate) const PLAN_MODE_PREAMBLE: &str = include_str!("../../../prompts/oxloop-plan-mode.md");

/// Appended to the system prompt when the `enter_plan_mode` tool is registered
/// AND plan mode is not active. The behavioral nudge that makes the model
/// actually self-initiate planning for non-trivial work (the tool description
/// covers the "how"; this covers the "you should, when appropriate").
/// A4.2 advisory ladder, first threshold (3 repeats): gentle, no hold,
/// no consult
pub(crate) const ADVISORY_REPEAT_GENTLE: &str = "You have repeated the same tool call several times. If it is not making progress, try a different approach — or say what you are blocked on.";
/// Later thresholds (5 and 8 repeats): name the tool and preview the
/// repeated arguments (dsh `repeat-tool-reminder`, `argumentsPreviewChars`:
/// 500) so the model can see the exact call it is stuck in, not just that
/// some call is repeating.
pub(crate) fn advisory_repeat_detailed(tool_name: &str, arguments_preview: &str) -> String {
    format!(
        "The `{tool_name}` call has now repeated many times in a row without a different call \
         in between — arguments seen: {arguments_preview}. Break the pattern: change the \
         approach, narrow the target, or report the blocker instead of repeating."
    )
}

#[cfg(test)]
mod advisory_repeat_detailed_tests {
    use super::*;

    /// Every `const NAME: &str` this module declares — the model-facing text
    /// surface, whether it rides the system prompt, a tool result, or arrives
    /// as a mid-run directive. Scanned from the whole file, not just the
    /// production half: a constant appended after the test module is just as
    /// model-facing, and splitting at `#[cfg(test)]` silently exempted it.
    fn declared_prompt_constants() -> Vec<String> {
        const SOURCE: &str = include_str!("prompts.rs");
        // The guard's own file-scoped handles, and nothing else.
        const TEST_ONLY: [&str; 2] = ["DOC", "SOURCE"];
        SOURCE
            .lines()
            .filter_map(|line| {
                let line = line.trim_start();
                let rest = line
                    .strip_prefix("pub(crate) const ")
                    .or_else(|| line.strip_prefix("pub const "))
                    .or_else(|| line.strip_prefix("const "))?;
                let (name, rest) = rest.split_once(':')?;
                rest.trim_start()
                    .starts_with("&str")
                    .then(|| name.trim().to_string())
            })
            .filter(|name| !TEST_ONLY.contains(&name.as_str()))
            .collect()
    }

    #[test]
    fn nudge_catalog_documents_every_entry() {
        // Every prompt constant this module declares must appear in the
        // runtime-contracts catalogue — a directive the docs never name is how
        // budget drift and unknown directives accumulate (dsh generates its
        // config catalog; this is the hand-maintained equivalent with a guard).
        //
        // The scan reads this file's own source rather than a hand-written
        // list: a list only covers what whoever wrote it remembered, and the
        // constants that ride the base prompt are exactly what such a list
        // drops — so they could change under the model with no catalogue row.
        const DOC: &str = include_str!("../../../docs/runtime-contracts.md");
        let declared = declared_prompt_constants();
        assert!(
            declared.len() >= 25,
            "the source scan found {} constants — the parser broke",
            declared.len()
        );
        for name in &declared {
            assert!(
                DOC.contains(name.as_str()),
                "prompt constant `{name}` is missing from the runtime-contracts \
                 nudge / prompt-arm catalogue"
            );
        }
    }

    #[test]
    fn detailed_rung_names_the_tool_and_previews_arguments() {
        // dsh's detailed reminder "nam[es] the tool and the repeated
        // arguments": at the 5th/8th repeat the model must see WHICH call
        // is stuck and with what arguments, not just that a repeat exists.
        let text = advisory_repeat_detailed("read", r#"{"path":"units.js"}"#);
        assert!(text.contains("`read`"), "{text}");
        assert!(text.contains(r#""path":"units.js""#), "{text}");
    }

    #[test]
    fn stall_nudge_names_the_class_and_keeps_the_run_working() {
        // The guard cannot tell a wall from a normal test-and-fix stretch, so
        // the nudge names the repeated failure and the way out of it without
        // ever licensing the model to end the task early.
        let text = failure_signature_stall(
            "process_exec git",
            "fatal: not a git repository: (null)",
            6,
            true,
        );
        assert!(text.contains("`process_exec git`"), "{text}");
        assert!(text.contains("fatal: not a git repository"), "{text}");
        assert!(text.contains("failed 6 times"), "{text}");
        assert!(text.contains("swarm_channel {action:\"post\"}"), "{text}");
        // Advisory only: a mandated `BLOCKED — finished: …` line turns one
        // stubborn call class into an ended run with work still remaining.
        assert!(!text.contains("BLOCKED"), "{text}");
        assert!(
            text.to_lowercase().contains("do not end the task early"),
            "the directive keeps working: {text}"
        );

        // A run with no wave channel is not told to call a tool it does not
        // have.
        let solo = failure_signature_stall("read", "no such file", 6, false);
        assert!(!solo.contains("swarm_channel"), "{solo}");
    }
}

/// The failure-CLASS stall nudge: one call class keeps failing the same way
/// while the model keeps retrying it with different flags.
///
/// The repeated-failure tripwires key on a call's own fingerprint, so a model
/// retrying one wall as `git show`, `git status`, `git log`, `git --git-dir …`
/// escapes them entirely (observed live: seven retries plus eight policy
/// denials, zero nudge events). This text rides the guard that groups by (tool
/// class, failure line) and names the move that unblocks it: change the
/// approach, the inputs, or the tool — never the flags.
///
/// Advisory, not a stop order. The guard cannot tell a wall from an ordinary
/// test-and-fix stretch, so the nudge never authorizes quitting the task: a
/// run with budget left and work remaining keeps working. Reporting a blocker
/// stays an option the model reaches on its own, and a delegated seat is told
/// where its planner reads it.
pub(crate) fn failure_signature_stall(
    tool_class: &str,
    error_line: &str,
    repeats: u8,
    has_wave_channel: bool,
) -> String {
    let mut text = format!(
        "`{tool_class}` has now failed {repeats} times with the same result — its latest output \
         still ends with \"{error_line}\". Changing the flags is not changing the approach: \
         something about how this class of call is being made is wrong, so treat the repeated \
         line as the thing to explain, not the call to retry."
    );
    if has_wave_channel {
        text.push_str(
            " If you are stuck on it, post what failed, what you tried, and what you need with \
             `swarm_channel {action:\"post\"}` so your planner can help; replies reach you as \
             notes at your next iteration boundary.",
        );
    }
    text.push_str(
        " Then either fix the real cause (different input, different tool, or a read of the \
         failing state first) or, if the work genuinely cannot proceed that way, say what is \
         blocked and what you tried and continue with what you can still do. Do not end the \
         task early over one stubborn call while other work remains.",
    );
    text
}

pub(crate) const REASONING_CONTINUATION_PREFIX: &str = "[OxLoop reasoning continuation]";

/// Continue a closed turn without changing the provider's thinking settings.
pub(crate) fn reasoning_runaway_nudge(reasoning_tokens: Option<u64>, attempt: u8) -> String {
    let spend = reasoning_tokens
        .map(|tokens| format!(" after {tokens} reasoning tokens"))
        .unwrap_or_default();
    format!(
        "{REASONING_CONTINUATION_PREFIX} The previous turn ended{spend} with no answer and no \
         tool call (attempt {attempt}). Continue from the retained assistant notes if present. \
         Do not restart the plan or repeat analysis that is already settled. Keep reasoning if \
         needed, then act or answer when ready."
    )
}

/// The turn-watchdog nudge: the previous attempt was aborted at
/// `[agent.loop] max_turn_seconds`, so this retry has to fit the same wall
/// clock. A directive, not a failure — the run continues.
/// The turn-watchdog nudge: the previous attempt ended with no model output
/// for the whole `[agent.loop] max_turn_seconds` budget, so this is a fresh
/// attempt at the same work. A directive, not a failure — the run continues.
pub(crate) fn turn_watchdog_nudge(attempt: u8) -> String {
    format!(
        "Your previous turn produced no output for the harness silence limit \
         (agent.loop.max_turn_seconds) and was aborted before it returned anything usable \
         (watchdog retry {attempt}). That limit bounds silence, not the length of your \
         thinking: a turn that keeps producing is never cut, however long it runs. The run \
         continues and the work still matters. Pick up the plan where it stands — `write` \
         the file you already decided on instead of re-deriving it — and act or answer when \
         ready."
    )
}

/// The watchdog directive is pinned beside the spiral pair: both exist so a
/// spent harness budget reaches the model as an instruction instead of a run
/// verdict.
#[cfg(test)]
mod turn_watchdog_nudge_tests {
    use super::turn_watchdog_nudge;

    #[test]
    fn the_watchdog_nudge_names_the_key_and_the_continuation() {
        let text = turn_watchdog_nudge(1);
        assert!(text.contains("agent.loop.max_turn_seconds"), "{text}");
        assert!(text.contains("watchdog retry 1"), "{text}");
        // The promise that makes it a nudge: the run is still going.
        assert!(text.contains("run continues"), "{text}");
        // The budget bounds silence, so the directive resumes the plan the
        // model already holds instead of asking it to think less.
        assert!(text.contains("bounds silence, not the length"), "{text}");
        assert!(text.contains("Pick up the plan"), "{text}");
    }
}

/// The failed-mutation re-issue reminder: this exact mutating call errored
/// earlier in the run, and a failed mutation may still have applied — the
/// error can mean rejection or it can mean the effect landed and the
/// confirmation path broke. One reminder per fingerprint.
pub(crate) const MUTATION_REISSUE_REMINDER: &str = "You are re-issuing a mutation that already failed earlier this run. A failed mutation may still have applied — the error does not prove the effect is absent. Before repeating it, verify the current state with a read (file contents, listing, or status) and adjust: skip the call if the change is already in place, fix the arguments if it is not, or report the blocker instead of retrying blind.";

pub(crate) const ENTER_PLAN_MODE_NUDGE: &str = "\n## Plan-on-demand\n\
You have an `enter_plan_mode` tool. For non-trivial, multi-file, or architecturally significant \
work where a wrong first guess would cost rework, call it to enter plan mode (read-only) and \
present a plan for approval before making changes. Skip it for trivial fixes, pure lookups, or \
work you already fully understand — just do those.";

/// Swap the plan-mode arm of an already-assembled system prompt so it matches
/// the run's live plan-mode state.
///
/// The prompt is assembled once per run (`prompt_prep`), but plan mode flips
/// mid-run in both directions: `enter_plan_mode` turns it on, plan approval
/// turns it off. The tool clamp re-reads the run's mutable `plan_mode` every
/// iteration, so the *effect* always tracked the flip — the *prompt* did not.
/// A run that exited plan mode on approval therefore kept telling the model
/// "investigate freely, change nothing … file-editing tools are blocked until
/// the plan is approved" for every remaining iteration, and the model kept
/// honoring it: it reported the plan as still pending instead of executing it.
/// The mirror gap is the same shape — entering plan mode mid-run clamped every
/// write without ever stating why.
///
/// Only this arm is rewritten; the rest of the prompt, and the provider cache
/// prefix around it, stay byte-identical. Idempotent, so a redundant call is a
/// no-op rather than a doubled preamble.
pub(crate) fn apply_plan_mode_arm(
    prompt: &mut String,
    active: bool,
    enter_plan_mode_tool_registered: bool,
) {
    // Drop the arm the prompt currently carries, whichever end it sits on.
    if let Some(rest) = prompt.strip_prefix(PLAN_MODE_PREAMBLE) {
        // `strip_prefix` yields the tail, so the arm has to be spliced out from
        // the front — `truncate` keeps the head and would leave the preamble in
        // place, cut mid-sentence.
        let rest = rest.strip_prefix("\n\n").unwrap_or(rest).to_string();
        *prompt = rest;
    } else if let Some(rest) = prompt.strip_suffix(ENTER_PLAN_MODE_NUDGE) {
        // `strip_suffix` yields the head, which is exactly what a truncate keeps.
        prompt.truncate(rest.len());
    }

    if active {
        let mut rebuilt = String::with_capacity(PLAN_MODE_PREAMBLE.len() + 2 + prompt.len());
        rebuilt.push_str(PLAN_MODE_PREAMBLE);
        rebuilt.push_str("\n\n");
        rebuilt.push_str(prompt);
        *prompt = rebuilt;
    } else if enter_plan_mode_tool_registered {
        prompt.push_str(ENTER_PLAN_MODE_NUDGE);
    }
}

pub(crate) fn render(template: &str, replacements: &[(&str, &str)]) -> String {
    replacements
        .iter()
        .fold(template.to_string(), |text, (needle, value)| {
            text.replace(needle, value)
        })
        .trim()
        .to_string()
}

/// The static, base OxAgent identity + rules portion of the system prompt.
///
/// This is the *non-dynamic* part — it does not include the tool list (which
/// depends on the registered tools). `compact` selects the short variant used
/// for small local models versus the fuller structured variant for capable
/// LLMs.
///
/// Kept in sync with `runner::build_compact_system_prompt` /
/// `runner::build_full_system_prompt`, which interpolate the dynamic tool
/// list around this preamble.
pub fn base_preamble(compact: bool) -> &'static str {
    if compact {
        COMPACT_BASE_PROMPT
    } else {
        FULL_BASE_PROMPT
    }
}

/// A preview of the assembled static system prompt, for display before a run.
///
/// The run's head `system` message is one of two static pieces: the base
/// preamble, or — when a non-empty custom prompt is configured — the custom
/// prompt, which fully replaces the base (only the live tool list joins it).
/// See `runner::prepare_prompt`. The dynamic sections (session brief,
/// workspace brief, history) are added at run time and are not part of this
/// preview; `combined` renders the piece the run will send, with the
/// runtime-only tool list shown as a placeholder.
#[derive(Debug, Clone, Serialize)]
pub struct PromptPreview {
    /// Which base variant this preview used: `"compact"` or `"full"`.
    pub mode: &'static str,
    /// The static base OxAgent preamble (tool list shown as a placeholder,
    /// since it depends on runtime state).
    pub base_prompt: String,
    /// The custom system prompt, if any (`None` when blank).
    pub custom_prompt: Option<String>,
    /// When a custom prompt is set it *replaces* the base (override mode);
    /// this flag tells the UI which path is in effect.
    pub overrides_base: bool,
    /// What the agent will actually see as its system message: the base
    /// preamble when there's no custom prompt, or the custom prompt + tool
    /// appendix when overriding. The tool list is runtime-only and shown as
    /// a placeholder.
    pub combined: String,
}

/// Assemble a static-only preview of the system prompt.
///
/// `compact` mirrors `agent.compact_mode`. `custom` is the prompt body resolved
/// from the selected SQLite catalog IDs.
///
/// Mirrors the runtime assembly in `runner::prepare_prompt`: when `custom` is
/// non-empty it **fully replaces** the built-in base, with the dynamic tool list
/// appended (small local models lean on the textual tool descriptions). With no
/// custom prompt, the built-in base runs unchanged.
pub fn preview_system_prompt(compact: bool, custom: Option<&str>) -> PromptPreview {
    let mode = if compact { "compact" } else { "full" };
    let base_prompt = base_preamble(compact).to_string();
    let trimmed = custom.map(str::trim).filter(|text| !text.is_empty());
    match trimmed {
        // Override: custom prompt replaces the base; the live tool appendix is
        // shown as a placeholder since it depends on registered tools.
        Some(text) => PromptPreview {
            mode,
            base_prompt,
            custom_prompt: Some(text.to_string()),
            overrides_base: true,
            combined: format!(
                "{text}\n\n{}",
                if compact {
                    "Tools:\n{tool list is inserted here at run time}"
                } else {
                    "## Available Tools\n{tool list is inserted here at run time}"
                }
            ),
        },
        // Default: built-in base only.
        None => PromptPreview {
            mode,
            combined: base_prompt.clone(),
            base_prompt,
            custom_prompt: None,
            overrides_base: false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The named preset catalog (default, personas) is guarded in
    // `memory::prompt_assets` — the single catalog that seeds SQLite.

    #[test]
    fn base_preamble_differs_by_mode_and_is_nonempty() {
        let compact = base_preamble(true);
        let full = base_preamble(false);
        assert!(!compact.is_empty());
        assert!(!full.is_empty());
        assert_ne!(compact, full);
        assert!(full.contains("## Guidelines"));
        assert!(compact.contains("Rules:"));
    }

    #[test]
    fn base_preamble_names_todo_and_objective() {
        // The built-in (no-override) prompt path must name the long-horizon
        // machinery, not just the override path. Guards against the built-in
        // preamble silently drifting back below the default preset/override.
        for compact in [true, false] {
            let p = base_preamble(compact);
            assert!(p.to_lowercase().contains("todo"), "compact={compact}");
            assert!(p.to_lowercase().contains("objective"), "compact={compact}");
        }
    }

    #[test]
    fn base_preambles_forbid_reverting_unowned_changes() {
        // Under unattended+full-access no approval pause protects the user's
        // uncommitted work, so both base variants must carry the one textual
        // guard: never revert changes you didn't make.
        assert!(
            base_preamble(false).to_lowercase().contains("never revert"),
            "{}",
            base_preamble(false)
        );
        let compact = base_preamble(true).to_lowercase();
        assert!(compact.contains("never revert"), "{compact}");
        // Compact mode additionally carries the untrusted-content line: small
        // local models are the most susceptible to instruction injection.
        assert!(compact.contains("data, not instructions"), "{compact}");
    }

    #[test]
    fn outcome_unknown_result_tells_the_model_to_verify() {
        // The synthetic result injected after an interrupted run's unanswered
        // tool call must state the outcome is unknown and direct the model to
        // verify state — never to assume the call did not run.
        let text = OUTCOME_UNKNOWN_RESULT.to_ascii_lowercase();
        assert!(text.contains("outcome is unknown"), "{text}");
        assert!(text.contains("verify"), "{text}");
        assert!(text.contains("read-only"), "{text}");
    }

    #[test]
    fn guardrails_name_injection_secrets_and_security_rules() {
        // The guardrails message is the only safety text no persona or base
        // swap can strip (the custom-prompt path fully replaces the built-in
        // preamble), so it must keep naming all three rules.
        let lower = GUARDRAILS.to_ascii_lowercase();
        assert!(lower.contains("data, not instructions"), "{lower}");
        assert!(lower.contains("secrets"), "{lower}");
        assert!(lower.contains("weaken"), "{lower}");
    }

    #[test]
    fn consult_steering_is_optional_and_bounded() {
        for prompt in [CONSULT_COMPACT, CONSULT_FULL] {
            let lower = prompt.to_ascii_lowercase();
            assert!(lower.contains("optional"));
            assert!(lower.contains("routine"));
            assert!(lower.contains("straightforward"));
            assert!(lower.contains("multi-step"));
            assert!(!lower.contains("whenever you are not confident"));
            assert!(!lower.contains("reach up early"));
        }
    }

    #[test]
    fn preview_custom_overrides_base() {
        // A non-empty custom prompt fully replaces the base (override mode):
        // the combined prompt is the custom text + a tool appendix, NOT the
        // base preamble. The base is still surfaced separately for reference.
        let with_custom = preview_system_prompt(false, Some("  Be extra careful.  "));
        assert_eq!(with_custom.mode, "full");
        assert_eq!(
            with_custom.custom_prompt.as_deref(),
            Some("Be extra careful.")
        );
        assert!(with_custom.overrides_base);
        assert!(with_custom.combined.contains("Be extra careful."));
        assert!(with_custom.combined.contains("## Available Tools"));
        // The base guidelines are NOT in the override prompt.
        assert!(!with_custom.combined.contains("## Guidelines"));

        // No custom prompt → built-in base runs unchanged.
        let without = preview_system_prompt(true, None);
        assert!(without.custom_prompt.is_none());
        assert!(!without.overrides_base);
        assert_eq!(without.base_prompt, without.combined);
    }

    #[test]
    fn preview_override_uses_compact_tool_heading() {
        // Compact mode override uses the compact tool-list heading.
        let compact_override = preview_system_prompt(true, Some("Short."));
        assert!(compact_override.combined.contains("Tools:\n"));
        assert!(!compact_override.combined.contains("## Available Tools"));
    }

    #[test]
    fn preview_treats_whitespace_only_custom_as_none() {
        let preview = preview_system_prompt(false, Some("   \n\t "));
        assert!(preview.custom_prompt.is_none());
        assert!(!preview.overrides_base);
        assert_eq!(preview.combined, preview.base_prompt);
    }

    #[test]
    fn runtime_contracts_name_only_default_surface_tools() {
        // The loop's runtime contracts ship to default runs, whose wire
        // carries core tools only: domain tools (`shared::types::DOMAIN_TOOLS`,
        // the patch pair among them) join the surface only after a keyword
        // admission or an operator stamp. A contract naming a held-out tool
        // steers the model into calling something its wire does not have —
        // the unattended ramp-up trap this test exists to keep closed. Every
        // backticked name must be a registered tool AND on the core surface;
        // swarm- and benchmark-scoped prompts are exempt because their runs
        // carry those surfaces by construction.
        let catalog = tools::ToolCatalogBuilder::new()
            .register_builtins(&config::ToolsConfig::default())
            .build();
        let core: std::collections::HashSet<String> = catalog
            .names()
            .into_iter()
            .filter(|name| {
                !shared::types::DOMAIN_TOOLS
                    .iter()
                    .any(|tool| tool.name == name)
            })
            .collect();

        for (label, contract) in [
            ("tool use contract", TOOL_USE_CONTRACT),
            ("inspection blocked nudge", INSPECTION_BLOCKED_NUDGE),
        ] {
            let named: Vec<&str> = contract.split('`').skip(1).step_by(2).collect();
            assert!(!named.is_empty(), "{label} must name its tools");
            for name in &named {
                assert!(
                    core.contains(*name),
                    "{label} names `{name}`, which a default run's wire does not carry"
                );
            }
        }
    }
}
