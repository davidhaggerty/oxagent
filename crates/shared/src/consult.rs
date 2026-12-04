//! Consult types — protocol shapes for upward (Small-Brain → Big-Brain)
//! delegation.
//!
//! These are the wire types that cross the `tools ↔ consult` crate boundary:
//! the `ConsultBroker` trait (defined in `crates/tools`) takes a
//! [`ConsultRequest`] (backed by a [`ConsultRunContext`]) and returns
//! [`ConsultResult`]. They live here in `shared` so neither `crates/tools`
//! (which defines the trait and threads it through [`ToolContext`]) nor
//! `crates/agent` (which builds the context) needs a dependency on
//! `crates/consult` — the impl lives in consult, the shapes live here.
//!
//! This is the inverse-direction sibling of `shared::swarm`. Swarm is the
//! Big-Brain-fans-out-to-children path; consult is the
//! Small-Brain-reaches-up-for-guidance path. The two share a trajectory shape
//! ([`crate::swarm::TrajectoryStepSummary`]) deliberately — there is no reason
//! to mirror the agent crate's step type twice.
//!
//! [`ToolContext`]: ../../tools/tool_context/struct.ToolContext.html

use serde::{Deserialize, Serialize};

use crate::swarm::TrajectoryStepSummary;
use crate::types::Timestamp;

/// One request a Small Brain makes when it calls the `consult` tool to ask the
/// Big Brain a focused question mid-turn.
///
/// The `question` is the load-bearing field — a single, focused sub-question
/// the Small Brain is stuck on or wants a second opinion on. `context` is
/// optional scratch the Small Brain can hand up (a summary of what it has
/// tried, the relevant file paths, the failing assertion) so the Big Brain
/// doesn't have to re-derive the situation from the workspace alone.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsultRequest {
    /// The focused question to put to the Big Brain.
    pub question: String,
    /// Optional context: prior attempts, relevant paths, constraints. Anything
    /// that helps the Big Brain answer without redoing the Small Brain's work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    /// Host-selected profile for harness-triggered consults. User-issued
    /// `consult` tool calls leave this unset and use the configured default Big
    /// Brain. The host validates this target; the model cannot select it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_profile: Option<String>,
}

/// What the Big Brain is allowed to do while answering a consult. Resolved
/// from `[consult] big_brain_access` once at launch and stamped onto the
/// [`ConsultRunContext`] so the impl doesn't re-read config on every call.
///
/// `ReadOnly` (the default) restricts the Big Brain to investigation — it may
/// read files, search, and run read-only commands, but it cannot mutate the
/// workspace. `WorkspaceWrite` additionally lets it create/edit files (via
/// `workspace_patch`) so it can draft changes the Small Brain immediately
/// adopts. Either way the Big Brain does **not** get the `consult` tool itself
/// — consult is one level only, enforced by the builtin tool allowlist.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsultAccess {
    /// Investigate only: read files, search, run read-only commands. No writes.
    #[default]
    ReadOnly,
    /// May also create/edit files in the Small Brain's workspace via
    /// `workspace_patch`, drafted for the Small Brain to adopt.
    WorkspaceWrite,
}

/// Terminal status of a Big-Brain consult run.
///
/// A trimmed mirror of `GrubRunStatus` — there is no `Cancelled` variant
/// because a consult cannot be cancelled independently of the Small-Brain
/// turn that contains it. If the parent turn is cancelled, the consult's
/// future simply never resolves and the broker surfaces that as `Failed`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConsultStatus {
    /// The Big Brain finished and produced a final response.
    Completed,
    /// The Big Brain exhausted its iteration budget before finishing.
    MaxIterations,
    /// The Big Brain exceeded the configured `max_turn_seconds` wall-clock
    /// bound and was reported as timed out. Distinct from
    /// `Failed` so the Small Brain can tell a hung run from an erroring one.
    Timeout,
    /// The Big Brain errored out before producing a trajectory.
    Failed,
}

impl ConsultStatus {
    /// Map a `TrajectoryRecord.status` string into the typed enum. Unknown
    /// strings (including the transient `"running"` and swarm's `"cancelled"`)
    /// collapse to [`Failed`] — a consult that didn't cleanly complete failed.
    pub fn from_trajectory_status(raw: &str) -> Self {
        match raw {
            "completed" => ConsultStatus::Completed,
            "max_iterations" => ConsultStatus::MaxIterations,
            _ => ConsultStatus::Failed,
        }
    }

    /// The snake_case wire string for this status (matches serde's
    /// serialization without paying a JSON round-trip).
    pub fn as_str(&self) -> &'static str {
        match self {
            ConsultStatus::Completed => "completed",
            ConsultStatus::MaxIterations => "max_iterations",
            ConsultStatus::Timeout => "timeout",
            ConsultStatus::Failed => "failed",
        }
    }
}

/// Per-call session context the `consult` tool builds from its `ToolContext`
/// and hands to the broker. Carries only what the broker can't know at wiring
/// time: the Small-Brain's session id (so the Big-Brain child session can
/// inherit the parent's project root), the effective approval policy (so the
/// Big Brain's scoped config respects the same policy the Small Brain is
/// running under), and the active OxLoop run id (so the broker can key its
/// per-turn consult ledger). Everything else — the Big-Brain profile, the
/// access level, the iteration cap — is resolved once at gateway wiring time.
#[derive(Debug, Clone)]
pub struct ConsultSession {
    /// The Small-Brain session id that initiated the consult. The Big-Brain
    /// child session's `parent_session_id` is set to this, and the broker
    /// reads the parent's project root so the Big Brain sees the same workspace.
    pub parent_session_id: String,
    /// The Small-Brain top-level run that owns this consult, when the host is
    /// supervising the turn. Used to link the child for cancellation and
    /// live-run introspection.
    pub parent_run_id: Option<String>,
    /// The effective approval policy for the Big-Brain child run, as a string
    /// (`"prompt"` | `"workspace"` | `"unattended"`). Falls back to `Workspace`
    /// if unrecognized. Derived from the Small Brain's `ToolContext` — either
    /// its per-session override or the global config.
    pub approval_policy: String,
    /// The active OxLoop run id on the Small Brain's session, when the consult
    /// fires inside an OxLoop turn. The broker keys its per-turn consult ledger
    /// (count + dedup) by this; a fresh run id each turn means the ledger resets
    /// naturally without an explicit clear. `None` outside OxLoop (e.g. a direct
    /// tool-execution test path) — the broker then skips budget enforcement.
    pub run_id: Option<String>,
}

/// The reach-up budget for the current Small-Brain turn, surfaced back on
/// every `ConsultResult` so the model knows how many consults it has left and
/// can conserve them. Present only when `[consult] max_per_turn` is set; absent
/// (serialized out) when the budget is unlimited.
///
/// This is the closed-loop signal that closes the "burning its budget on
/// over-consulting" hole the consult crate documents: without it the Small
/// Brain has no way to know whether it should hoard its next reach-up or spend
/// it freely. The count reflects consults already consumed this OxLoop turn
/// (including the one this result belongs to), after dedup — a duplicate
/// question does NOT decrement the remaining budget.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsultBudget {
    /// Consults used so far this turn, including this one.
    pub used: usize,
    /// The configured per-turn cap.
    pub max: usize,
    /// `max - used` (clamped at 0). 0 means the budget is exhausted — the next
    /// consult will be refused by the broker.
    pub remaining: usize,
}

/// Full result of one consult, returned to the Small Brain.
///
/// Carries the Big Brain's final text plus every step (tool calls + results +
/// token counts) so the Small Brain can integrate the whole trajectory, not
/// just the final paragraph. Built by `crates::consult::Broker` from the
/// `agent::TrajectoryRecord` the pool returns.
///
/// Unlike `GrubRunResult`, there is no artifact summary and no apply
/// identifiers — the Big Brain ran on the Small Brain's own workspace, so any
/// changes it made are already on the Small Brain's working tree. We only
/// surface the list of `changed_files` so the Small Brain knows where to look.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsultResult {
    /// Session id of the Big-Brain child session (channel `"consult"`).
    pub session_id: String,
    /// The Big-Brain profile that answered.
    pub profile: String,
    /// Terminal status of the consult run.
    pub status: ConsultStatus,
    /// The Big Brain's final answer. The Small Brain reads this first.
    pub final_response: Option<String>,
    /// Final reasoning text, when the provider exposes chain-of-thought.
    pub final_reasoning: Option<String>,
    /// Error string, set only on `Failed` runs.
    pub error: Option<String>,
    /// Files the Big Brain modified (workspace-relative paths), captured for
    /// `workspace_write` consults so the Small Brain knows what changed.
    /// Empty for `read_only` consults and failed runs.
    pub changed_files: Vec<String>,
    /// Every step the Big Brain took, in order. The Small Brain can read these
    /// to see the Big Brain's tool calls and results, not just its final text.
    pub steps: Vec<TrajectoryStepSummary>,
    /// Total prompt tokens billed for the consult.
    pub prompt_tokens: usize,
    /// Total completion tokens billed for the consult.
    pub completion_tokens: usize,
    /// prompt + completion.
    pub total_tokens: usize,
    /// Per-turn reach-up budget, present only when `[consult] max_per_turn` is
    /// set. Lets the Small Brain see how many consults it has left this turn.
    /// `None` (serialized out) when the budget is unlimited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<ConsultBudget>,
    /// Operator/model-facing note stamped when the parent workspace could not
    /// be resolved (or wasn't declared) and the Big Brain answered against its
    /// profile workspace instead — F-28: the consult must be loud about
    /// advising on a workspace that may not be the parent's repository.
    /// `None` (serialized out) on the normal path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_note: Option<String>,
}

/// One consult run as projected to operator surfaces (REST/CLI/slash reads) —
/// the persisted row (see [`ConsultResult`] for the in-turn wire shape) with a
/// live supervisor overlay. The projection is a summary, not the trajectory:
/// it carries the Big Brain's answer, the profile that answered, cost, and
/// status so an operator can see what consult fired, what it said, and what it
/// cost without reading the transcript.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsultRunSummary {
    /// The consult child run's id.
    pub run_id: String,
    /// The consult child session (the Big Brain's session, channel `"consult"`).
    pub session_id: String,
    /// Status, overlaid from the live supervisor when the run is active
    /// (persisted status otherwise).
    pub status: String,
    /// When the consult started.
    pub started_at: Timestamp,
    /// When the consult ended; `None` while active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<Timestamp>,
    /// The Big Brain's model.
    pub model: String,
    /// The Big-Brain profile that answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_agent: Option<String>,
    /// Total prompt tokens billed for the consult.
    pub prompt_tokens: usize,
    /// Total completion tokens billed for the consult.
    pub completion_tokens: usize,
    /// prompt + completion.
    pub total_tokens: usize,
    /// Provider-reported cached input tokens for the consult's own run — the
    /// Big Brain's prefix-cache hits (its own iterations, and the shared
    /// scaffold a previous consult's child already cached). 0 when the
    /// provider reports no breakdown.
    #[serde(default)]
    pub cached_input_tokens: usize,
    /// Provider-reported cache-write tokens (Messages-wire providers), when the
    /// provider reports a breakdown.
    #[serde(default)]
    pub cache_write_tokens: usize,
    /// Provider-reported full-price (cache-miss) input tokens — accumulated
    /// only from calls where the provider reported a breakdown, never
    /// estimated. 0 when no call reported one.
    #[serde(default)]
    pub cache_miss_tokens: usize,
    /// Number of the consult run's LLM calls whose usage carried any
    /// provider-reported cache breakdown. 0 = the provider reported nothing
    /// (or the row predates the column) — the "n/a" case the rate must not
    /// read as a measured 0%.
    #[serde(default)]
    pub cache_breakdown_calls: usize,
    /// `cached_input_tokens / prompt_tokens` in basis points — `Some` only
    /// when at least one call reported a breakdown (a measured 0% stays
    /// visible as 0), `None` (serialized out) when the provider reported
    /// nothing or the run billed no prompt tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_hit_rate_bps: Option<u32>,
    /// Error string, set only on failed runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The Big Brain's final answer — the reason an operator opens this list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_response: Option<String>,
}

// ─── consult digest ─────────────────────────────────────────────────────────
//
// The `consult` tool result is a digest, not the pretty-printed full
// `ConsultResult` JSON: that form would spend a third of the parent model's
// wire view (`max_tool_output_chars`, head+tail) on JSON syntax, crowd out
// signal with the Big Brain's middle-step tool outputs, and leave the answer's
// visibility dependent on serialization order. The digest below renders: the
// answer first and verbatim, changed files, then a compact execution trace in
// the compaction-digest conventions. The full JSON rides the same ToolResult
// on `data` (and the spool when oversized), so nothing is lost.

/// Answer budget inside the digest. Large enough to carry a real
/// recommendation; the whole digest stays small enough to fit inside the
/// default `max_tool_output_chars` wire view alongside the trace.
const DIGEST_MAX_ANSWER_CHARS: usize = 3_000;
/// How many Big-Brain steps the trace renders before eliding the middle.
const DIGEST_MAX_STEPS: usize = 12;
/// Trace line caps — the compaction-digest conventions (`[Asst tool]` args
/// ≤ 120 ch, `[Tool]` outcome ≤ 80 ch).
const DIGEST_MAX_ARGS_CHARS: usize = 120;
const DIGEST_MAX_OUTCOME_CHARS: usize = 80;
const DIGEST_MAX_PROSE_CHARS: usize = 160;

/// Render a [`ConsultResult`] as the compact, model-facing digest returned by
/// the `consult` tool: header, the Big Brain's answer verbatim (bounded),
/// changed files, then the execution trace. Deterministic — the parent's
/// replayed history must render identical bytes across rebuilds.
pub fn render_consult_digest(result: &ConsultResult) -> String {
    use crate::text::compact;
    let mut out = String::new();
    out.push_str(&format!(
        "Big Brain {} answered ({}), {} tokens ({} in / {} out).",
        result.profile,
        result.status.as_str(),
        result.total_tokens,
        result.prompt_tokens,
        result.completion_tokens
    ));
    if let Some(note) = &result.workspace_note {
        out.push_str(&format!("\nNote: {}", compact(note, 200)));
    }
    match (&result.final_response, &result.error) {
        (Some(answer), _) if !answer.trim().is_empty() => {
            out.push_str("\n\nAnswer:\n");
            out.push_str(&compact(answer, DIGEST_MAX_ANSWER_CHARS));
        }
        (_, Some(error)) => {
            out.push_str("\n\nAnswer: the consult produced no final answer.");
            out.push_str(&format!("\nError: {}", compact(error, 400)));
        }
        _ => out.push_str("\n\nAnswer: the consult produced no final answer."),
    }
    if !result.changed_files.is_empty() {
        out.push_str(&format!(
            "\n\nChanged files: {}",
            result.changed_files.join(", ")
        ));
    }
    if !result.steps.is_empty() {
        out.push_str("\n\nHow it investigated:");
        let elided = result.steps.len().saturating_sub(DIGEST_MAX_STEPS);
        let steps: Vec<&TrajectoryStepSummary> = if elided > 0 {
            // Keep the first steps (the question's framing) and the last (the
            // path to the answer); elide the middle.
            let head = &result.steps[..2];
            let tail = &result.steps[result.steps.len() - (DIGEST_MAX_STEPS - 2)..];
            out.push_str(&format!(
                "\n[… {elided} middle steps elided; full trajectory in this result's data payload …]"
            ));
            head.iter().chain(tail.iter()).collect()
        } else {
            result.steps.iter().collect()
        };
        for step in steps {
            let index = step.iteration;
            let prose = step.llm_content.trim();
            if !prose.is_empty() {
                out.push_str(&format!(
                    "\n[{index}] {}",
                    compact(prose, DIGEST_MAX_PROSE_CHARS)
                ));
            }
            for call in &step.tool_calls {
                let name = call
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("tool");
                let args = call
                    .get("arguments")
                    .map(|value| value.to_string())
                    .unwrap_or_default();
                out.push_str(&format!(
                    "\n[{index} tool] {}({})",
                    name,
                    compact(&args, DIGEST_MAX_ARGS_CHARS)
                ));
            }
            for tool_result in &step.tool_results {
                let name = tool_result
                    .get("tool_name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("tool");
                let outcome = tool_result
                    .get("output")
                    .and_then(serde_json::Value::as_str)
                    .or_else(|| tool_result.get("error").and_then(serde_json::Value::as_str))
                    .unwrap_or("");
                out.push_str(&format!(
                    "\n[{index} result] {}: {}",
                    name,
                    compact(outcome, DIGEST_MAX_OUTCOME_CHARS)
                ));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consult_request_round_trip() {
        let req = ConsultRequest {
            question: "How should I structure the retry loop?".to_string(),
            context: Some("I tried exponential backoff but it spins on 429.".to_string()),
            target_profile: None,
        };
        let json = serde_json::to_string(&req).unwrap();
        let back: ConsultRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(back.question, req.question);
        assert_eq!(back.context, req.context);
    }

    #[test]
    fn consult_request_minimal_omits_context() {
        let req = ConsultRequest {
            question: "Quick question".to_string(),
            context: None,
            target_profile: None,
        };
        let json = serde_json::to_string(&req).unwrap();
        // context is skipped when None
        assert!(!json.contains("context"));
        let back: ConsultRequest = serde_json::from_str(&json).unwrap();
        assert!(back.context.is_none());
    }

    #[test]
    fn consult_access_serde_snake_case() {
        assert_eq!(
            serde_json::to_string(&ConsultAccess::ReadOnly).unwrap(),
            "\"read_only\""
        );
        assert_eq!(
            serde_json::to_string(&ConsultAccess::WorkspaceWrite).unwrap(),
            "\"workspace_write\""
        );
        let ro: ConsultAccess = serde_json::from_str("\"read_only\"").unwrap();
        assert_eq!(ro, ConsultAccess::ReadOnly);
        let ww: ConsultAccess = serde_json::from_str("\"workspace_write\"").unwrap();
        assert_eq!(ww, ConsultAccess::WorkspaceWrite);
    }

    #[test]
    fn consult_access_default_is_read_only() {
        assert_eq!(ConsultAccess::default(), ConsultAccess::ReadOnly);
    }

    #[test]
    fn consult_status_from_trajectory_status() {
        assert_eq!(
            ConsultStatus::from_trajectory_status("completed"),
            ConsultStatus::Completed
        );
        assert_eq!(
            ConsultStatus::from_trajectory_status("max_iterations"),
            ConsultStatus::MaxIterations
        );
        // unknown / transient / cancelled all collapse to Failed
        assert_eq!(
            ConsultStatus::from_trajectory_status("running"),
            ConsultStatus::Failed
        );
        assert_eq!(
            ConsultStatus::from_trajectory_status("cancelled"),
            ConsultStatus::Failed
        );
        assert_eq!(
            ConsultStatus::from_trajectory_status(""),
            ConsultStatus::Failed
        );
    }

    #[test]
    fn consult_result_round_trip() {
        let result = ConsultResult {
            session_id: "s2".to_string(),
            profile: "big-brain".to_string(),
            status: ConsultStatus::Completed,
            final_response: Some("Use jittered backoff.".to_string()),
            final_reasoning: None,
            error: None,
            changed_files: vec!["src/retry.rs".to_string()],
            steps: Vec::new(),
            prompt_tokens: 100,
            completion_tokens: 50,
            total_tokens: 150,
            budget: None,
            workspace_note: None,
        };
        let json = serde_json::to_string(&result).unwrap();
        // budget None is skipped from the wire shape (opt-in only).
        assert!(!json.contains("budget"));
        let back: ConsultResult = serde_json::from_str(&json).unwrap();
        assert_eq!(back.profile, "big-brain");
        assert_eq!(back.status, ConsultStatus::Completed);
        assert_eq!(back.changed_files, vec!["src/retry.rs".to_string()]);
        assert_eq!(back.total_tokens, 150);
        assert!(back.budget.is_none());
    }

    // ─── digest rendering ────────────────────────────────────────────────

    use crate::swarm::TrajectoryStepSummary;

    fn digest_fixture(steps: Vec<TrajectoryStepSummary>) -> ConsultResult {
        ConsultResult {
            session_id: "consult-child".to_string(),
            profile: "big-brain".to_string(),
            status: ConsultStatus::Completed,
            final_response: Some("Use jittered backoff with a 60s cap.".to_string()),
            final_reasoning: Some("thinking... (long deliberation)".to_string()),
            error: None,
            changed_files: vec!["src/retry.rs".to_string()],
            steps,
            prompt_tokens: 1_000,
            completion_tokens: 500,
            total_tokens: 1_500,
            budget: None,
            workspace_note: None,
        }
    }

    fn step(iteration: usize) -> TrajectoryStepSummary {
        TrajectoryStepSummary {
            iteration,
            llm_content: format!("Iteration {iteration}: examining the retry path."),
            finish_reason: Some("tool_calls".to_string()),
            tool_calls: vec![serde_json::json!({
                "name": "read",
                "arguments": { "path": "src/retry.rs" }
            })],
            tool_results: vec![serde_json::json!({
                "tool_name": "read",
                "output": "fn retry(...) { loop { backoff() } }"
            })],
            llm_reasoning: Some("internal reasoning".to_string()),
            prompt_tokens: 100,
            completion_tokens: 50,
            total_tokens: 150,
        }
    }

    #[test]
    fn digest_leads_with_the_answer_and_renders_the_trace() {
        let digest = render_consult_digest(&digest_fixture(vec![step(1)]));
        // Header, answer verbatim, changed files, trace — in that order.
        let header = digest.find("big-brain answered (completed)").unwrap();
        let answer = digest
            .find("Answer:\nUse jittered backoff with a 60s cap.")
            .unwrap();
        let files = digest.find("Changed files: src/retry.rs").unwrap();
        let trace = digest.find("[1 tool] read(").unwrap();
        let outcome = digest.find("[1 result] read:").unwrap();
        assert!(header < answer && answer < files && files < trace && trace < outcome);
        assert!(digest.contains("1000 in / 500 out"), "{digest}");
        // Reasoning is deliberately omitted — the Small Brain integrates the
        // answer, not the Big Brain's deliberation.
        assert!(!digest.contains("internal reasoning"), "{digest}");
    }

    #[test]
    fn digest_elides_the_middle_when_steps_exceed_the_cap() {
        let steps: Vec<_> = (1..=DIGEST_MAX_STEPS + 4).map(step).collect();
        let digest = render_consult_digest(&digest_fixture(steps));
        // 16 steps, cap 12: head keeps iterations 1-2, tail keeps the last 10
        // (7-16), the middle 4 are elided.
        assert!(digest.contains("middle steps elided"), "{digest}");
        assert!(digest.contains("[1 tool]"), "{digest}");
        assert!(digest.contains("[7 tool]"), "{digest}");
        assert!(
            digest.contains(&format!("[{} tool]", DIGEST_MAX_STEPS + 4)),
            "{digest}"
        );
        // An elided middle step does not.
        assert!(!digest.contains("[4 tool]"), "{digest}");
    }

    #[test]
    fn digest_bounds_the_answer_and_trace_lines() {
        let mut result = digest_fixture(vec![step(1)]);
        result.final_response = Some("x".repeat(DIGEST_MAX_ANSWER_CHARS + 2_000));
        let digest = render_consult_digest(&result);
        assert!(digest.len() < DIGEST_MAX_ANSWER_CHARS + 2_000);
        let mut wide = step(1);
        wide.tool_calls = vec![serde_json::json!({
            "name": "grep",
            "arguments": { "query": &"q".repeat(500) }
        })];
        let digest = render_consult_digest(&digest_fixture(vec![wide]));
        let line = digest.lines().find(|l| l.contains("[1 tool]")).unwrap();
        assert!(line.chars().count() < DIGEST_MAX_ARGS_CHARS + 40, "{line}");
    }

    #[test]
    fn digest_renders_failures_without_an_answer() {
        let mut result = digest_fixture(Vec::new());
        result.status = ConsultStatus::Timeout;
        result.final_response = None;
        result.error = Some("consult exceeded max_turn_seconds (600s)".to_string());
        let digest = render_consult_digest(&result);
        assert!(digest.contains("timeout"), "{digest}");
        assert!(digest.contains("no final answer"), "{digest}");
        assert!(digest.contains("max_turn_seconds"), "{digest}");
    }

    #[test]
    fn digest_surfaces_the_workspace_note() {
        let mut result = digest_fixture(Vec::new());
        result.workspace_note = Some("profile workspace fallback".to_string());
        assert!(render_consult_digest(&result).contains("profile workspace fallback"));
    }
}
