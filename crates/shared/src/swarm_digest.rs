//! The Big-Brain-facing child digest (F-SWARM-11/13 lineage): the compact,
//! bounded text a planner sees per child — in `swarm_spawn` wave results and
//! in background-wave completion injections. Lives in `shared` next to the
//! wire shapes it renders so `crates/agent` (which cannot depend on
//! `crates/swarm` — the dependency points the other way) can render the
//! exact same contract for background completions. `crates/swarm`
//! re-exports everything, so its callers never changed.

use crate::swarm::{GrubRunResult, GrubRunStatus};

/// Cap on the child's final-answer text included in the Big-Brain summary. The
/// full answer lives in the child's flight receipt and the digest points at it
/// when the text is cut; the cap is generous enough for a research report with
/// its evidence table, and still bounds a child that dumped a multi-KB file
/// body into its final text.
const SUMMARY_FINAL_ANSWER_CAP: usize = 4000;

/// Cap on the number of changed-file paths listed per child. A child that
/// touched hundreds of files (e.g. a bulk reformat) would otherwise dominate
/// the summary; the operator can see the full list in the receipt/diff.
const SUMMARY_CHANGED_FILES_CAP: usize = 20;

/// Cap on the per-child `task:` echo in the digest. The echo lets the Big
/// Brain correlate a result with the delegation that produced it, but the
/// full task text is re-billed on every later wave — with epic task
/// contracts the echo was the digest's main growth vector. 500 chars is
/// plenty to recognize the task; the planner wrote it, so it knows it.
const SUMMARY_TASK_ECHO_CAP: usize = 500;

/// Wave-2+ compact tier: the error string cap. A failed child's reason fits
/// in a sentence; the full string stays on the receipt.
const COMPACT_ERROR_CAP: usize = 200;

/// Wave-2+ compact tier: one-line answer cap. Later waves only need to know
/// each sibling's outcome, not reread its full report (whose context the
/// planner still carries from wave 1). Wide enough for the outcome plus its
/// numbers and paths; a cut answer carries the receipt pointer below.
const COMPACT_ANSWER_CAP: usize = 800;

/// Wave-2+ compact tier: changed-file paths cap. Paths only — the planner
/// integrating later waves needs locations, not commentary.
const COMPACT_CHANGED_FILES_CAP: usize = 10;

/// Build a compact, Big-Brain-facing summary of a wave's child results.
///
/// This is what the `swarm_spawn` tool puts in its output text — NOT the full
/// `Vec<GrubRunResult>`. The full trajectory (every step's `llm_content`,
/// `tool_calls`, `tool_results`, reasoning) blows the Big Brain's context
/// window across multiple waves: a single child with a 10-step trajectory can
/// serialize to tens of KB, and a 4-child wave × 3 waves is easily 100s of KB
/// of tool-result text sitting in the parent's history. The parent's own
/// compression logic then starts summarizing away the very child outputs it
/// needs to integrate.
///
/// Two tiers, keyed by `wave_index` (the 3-up audit's planner token diet —
/// docs/grug-swarm.md §2a):
/// - **Wave 1** (full tier): the complete per-child shape — final answer up to
///   [`SUMMARY_FINAL_ANSWER_CAP`], changed files up to
///   [`SUMMARY_CHANGED_FILES_CAP`], artifact block verbatim, tool-name counts.
///   Wave 1's results are the planner's primary integration input.
/// - **Wave ≥ 2** (compact tier): status, error ≤ [`COMPACT_ERROR_CAP`], a
///   one-line answer ≤ [`COMPACT_ANSWER_CAP`], changed-file paths only (≤
///   [`COMPACT_CHANGED_FILES_CAP`]), token totals, tool counts — and the
///   artifact block **verbatim and unchanged** (`swarm_apply` resolves
///   children by `child_index` + commit; that block is a contract, not prose).
///   Later waves only need outcomes — the planner's context still carries the
///   wave-1 detail.
///
/// Both tiers cap the `task:` echo at [`SUMMARY_TASK_ECHO_CAP`].
///
/// The full `GrubRunResult` (with all steps) is unchanged — it still flows
/// through the orchestrator into the child's flight receipt (`agent_flight_*
/// receipts`) and the `swarm_children` table, so the operator's review/apply
/// flow and the diff viewer get the complete detail. Only the tool *output
/// text* is summarized.
pub fn summarize_for_big_brain(results: &[GrubRunResult], wave_index: usize) -> String {
    let compact = wave_index >= 2;
    let mut out = String::new();
    if compact {
        out.push_str(&format!(
            "Swarm wave {wave_index} complete: {} child result(s) (compact digest; \
             full reports from wave 1 are already in your context).\n",
            results.len()
        ));
    } else {
        out.push_str(&format!(
            "Swarm wave complete: {} child result(s).\n",
            results.len()
        ));
    }
    if !results.is_empty() {
        out.push_str(&coverage_line(results));
    }
    for (idx, result) in results.iter().enumerate() {
        write_child_summary(&mut out, idx + 1, result, compact);
    }
    out
}

/// The wave's coverage rollup: how many children completed, and which did
/// not, with the reason. The per-child blocks below carry the detail, but a
/// planner integrating many results can skim past one failed block — the
/// rollup puts the completed count and every uncompleted child on one line
/// at the top, so a partial wave is impossible to miss and the planner can
/// name the gap instead of reporting the wave as done.
fn coverage_line(results: &[GrubRunResult]) -> String {
    let completed = results
        .iter()
        .filter(|result| result.status == GrubRunStatus::Completed)
        .count();
    if completed == results.len() {
        return format!(
            "Coverage: {completed}/{} children completed.\n",
            results.len()
        );
    }
    let mut out = format!(
        "Coverage: {completed}/{} children completed; the wave is INCOMPLETE:\n",
        results.len()
    );
    for (idx, result) in results.iter().enumerate() {
        if result.status == GrubRunStatus::Completed {
            continue;
        }
        let reason = result
            .error
            .as_deref()
            .map(|error| truncate_str(error, COMPACT_ERROR_CAP))
            .unwrap_or_else(|| {
                "no error recorded — read this child's final answer for what was left undone"
                    .to_string()
            });
        out.push_str(&format!(
            "- Child {} ({}): {reason}\n",
            idx + 1,
            status_word(&result.status)
        ));
    }
    out
}

/// F-SWARM-13: one background child's digest, full tier — the planner never
/// saw this result in a wave tool result, so it renders complete. The header
/// names the delivery channel (injected system note), not a wave.
pub fn summarize_background_child(result: &GrubRunResult) -> String {
    let mut out = String::new();
    write_child_summary(&mut out, 1, result, false);
    out
}

/// One child's digest lines — shared by the wave tiers and the background
/// renderer so the artifact/resume/PR contracts render identically
/// everywhere. `child_number` is the 1-based display index.
fn write_child_summary(
    out: &mut String,
    child_number: usize,
    result: &GrubRunResult,
    compact: bool,
) {
    {
        out.push_str(&format!("\n--- Child {child_number} ---\n"));
        out.push_str(&format!("specialist: {}\n", result.specialist));
        out.push_str(&format!(
            "task{}: {}\n",
            if result.task.chars().count() > SUMMARY_TASK_ECHO_CAP {
                " (truncated)"
            } else {
                ""
            },
            truncate_str(&result.task, SUMMARY_TASK_ECHO_CAP)
        ));
        out.push_str(&format!("status: {}\n", status_word(&result.status)));

        // The resume affordance rides directly under the status it belongs to.
        write_resume_hint(out, result);

        // A blocked child's structured report (the `BLOCKED —` protocol) —
        // the planner re-delegates from these three lines, so they render
        // above the raw error and the final answer.
        if let Some(blocked) = &result.blocked {
            let cap = if compact { COMPACT_ERROR_CAP } else { 200 };
            out.push_str(&format!(
                "blocked — finished: {}\n",
                truncate_str(&blocked.finished, cap)
            ));
            out.push_str(&format!(
                "blocked — remaining: {}\n",
                truncate_str(&blocked.remaining, cap)
            ));
            out.push_str(&format!(
                "blocked — next: {}\n",
                truncate_str(&blocked.next_step, cap)
            ));
        }

        // The error string (if any) is more useful than the final answer for a
        // failed/MaxIterations child — surface it first.
        if let Some(error) = &result.error {
            let cap = if compact { COMPACT_ERROR_CAP } else { 500 };
            out.push_str(&format!("error: {}\n", truncate_str(error, cap)));
        }

        // Final answer — truncated. Skip if empty (a failed run often has none).
        if let Some(answer) = &result.final_response {
            if !answer.trim().is_empty() {
                if compact {
                    let one_line = one_line(answer);
                    let (text, truncated) = truncate_str_mark(&one_line, COMPACT_ANSWER_CAP);
                    out.push_str(&format!(
                        "final_answer{}: {}\n",
                        if truncated { " (truncated)" } else { "" },
                        text
                    ));
                    if truncated {
                        write_full_answer_pointer(out, result);
                    }
                } else {
                    let (text, truncated) = truncate_str_mark(answer, SUMMARY_FINAL_ANSWER_CAP);
                    out.push_str(&format!(
                        "final_answer{}:\n{}\n",
                        if truncated { " (truncated)" } else { "" },
                        text.trim_end()
                    ));
                    if truncated {
                        write_full_answer_pointer(out, result);
                    }
                }
            }
        }

        // Changed files — truncated list; paths only in the compact tier.
        if !result.changed_files.is_empty() {
            if compact {
                let cap = COMPACT_CHANGED_FILES_CAP;
                out.push_str(&format!(
                    "changed_files ({}):\n",
                    result.changed_files.len()
                ));
                for path in result.changed_files.iter().take(cap) {
                    out.push_str(&format!("  - {}\n", path));
                }
                if result.changed_files.len() > cap {
                    out.push_str(&format!(
                        "  ... and {} more (see receipt/diff)\n",
                        result.changed_files.len() - cap
                    ));
                }
            } else {
                let shown = result.changed_files.len().min(SUMMARY_CHANGED_FILES_CAP);
                out.push_str(&format!(
                    "changed_files ({}):\n",
                    result.changed_files.len()
                ));
                for path in result.changed_files.iter().take(shown) {
                    out.push_str(&format!("  - {}\n", path));
                }
                if result.changed_files.len() > shown {
                    out.push_str(&format!(
                        "  ... and {} more (see receipt/diff)\n",
                        result.changed_files.len() - shown
                    ));
                }
            }
        }

        // Artifact summary — preserved verbatim so swarm_apply can identify the
        // child by its index + commit. This is already compact by design, and
        // it is a contract (not prose): identical shape in both tiers.
        write_artifact_block(out, result);

        // Token totals, then the tool-call summary (names + counts, NOT full
        // results, so the Big Brain sees *what* each child did without the
        // multi-KB bodies). Missing usage and steps are unknown, not evidence
        // that the child never started.
        // The step count is `steps.len()` for a returned trajectory, else the
        // durable count the orchestrator backfilled onto a synthetic result.
        let step_count = result.steps.len().max(result.step_count);
        if step_count == 0 && result.total_tokens == 0 {
            out.push_str("tokens: unknown — the child's run ended before it reported usage\n");
            out.push_str("steps: unknown — no OxLoop step was recorded\n");
        } else {
            out.push_str(&format!(
                "tokens: {} total ({} prompt + {} completion)\n",
                result.total_tokens, result.prompt_tokens, result.completion_tokens
            ));
            if result.steps.is_empty() {
                out.push_str(&format!(
                    "steps: {step_count} (from the child's durable run — its trajectory \
                     was not returned)\n"
                ));
            } else {
                let tool_summary = summarize_tool_usage(result);
                // A failed child's steps are its durable tail, not the whole
                // trajectory — name the window so a partial tool count never
                // reads as the child's full call history.
                let window = if result.steps.len() < step_count {
                    format!(", last {}", result.steps.len())
                } else {
                    String::new()
                };
                out.push_str(&format!(
                    "steps: {step_count} (tools used{window}: {tool_summary})\n"
                ));
            }
        }
    }
}

/// A truncated answer's way back to the whole text: the complete copy lives
/// on the child's flight receipt (`agent_flight_receipts.final_response`),
/// keyed by the child session id — the one id a completed child's block would
/// otherwise omit. Emitted only when the answer was actually cut, so a
/// fitting report pays nothing.
fn write_full_answer_pointer(out: &mut String, result: &GrubRunResult) {
    out.push_str(&format!(
        "full_answer: session {} — agent_flight_receipts.final_response via memory_query\n",
        result.session_id
    ));
}

/// F-SWARM-09 (Kimi's `<resume_hint>`): a child whose run did not finish —
/// `max_iterations` or `failed` — is continuable rather than redoable: its
/// durable session carries the task contract and every step it took, and
/// `swarm_spawn {resume: [id]}` picks it back up. The hint line carries the
/// session id — the digest's only id surface, emitted exactly for unfinished
/// children (a completed child has nothing to continue; its id would be pure
/// re-billed planner context) and in both tiers, because resuming is a
/// later-wave move and later waves render compact. A cancelled child gets no
/// hint — cancellation is deliberate, not an interruption to undo.
fn write_resume_hint(out: &mut String, result: &GrubRunResult) {
    if !matches!(
        result.status,
        GrubRunStatus::MaxIterations | GrubRunStatus::Failed
    ) {
        return;
    }
    out.push_str(&format!(
        "resume_hint: continue this child with swarm_spawn {{\"resume\": [\"{}\"]}}\n",
        result.session_id
    ));
}

/// The artifact lines of a child's digest — shared by both tiers so the
/// `swarm_apply` contract (child_index + commit) can never drift between the
/// full wave-1 rendering and the compact wave-2+ rendering.
fn write_artifact_block(out: &mut String, result: &GrubRunResult) {
    let Some(artifact) = &result.artifact else {
        return;
    };
    out.push_str(&format!("artifact: status={}, ", artifact.status));
    out.push_str(&format!(
        "files={}, +{}/-{}\n",
        artifact.changed_file_count, artifact.insertions, artifact.deletions
    ));
    if let Some(child_index) = artifact.child_index {
        out.push_str(&format!(
            "  child_index (for swarm_apply): {}\n",
            child_index
        ));
    }
    if let Some(sha) = &artifact.commit_sha {
        out.push_str(&format!("  commit: {}\n", sha_short(sha)));
    }
    // F-SWARM-12: the PR fan-out landing — when the child's work was
    // published, the URL is the planner's reporting surface (report the PR,
    // don't apply).
    if let Some(pr_url) = &artifact.pr_url {
        out.push_str(&format!("  pull_request: {pr_url}\n"));
    }
}

/// Collapse a multi-line answer to a single line: newlines become spaces and
/// runs of whitespace collapse, so the compact tier's one-line summary reads
/// as a sentence.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// One-line per-child tool usage: "workspace (3), workspace_patch (2)".
/// Empty if the child made no tool calls.
fn summarize_tool_usage(result: &GrubRunResult) -> String {
    let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for step in &result.steps {
        for call in &step.tool_calls {
            // Each tool_call is a JSON object; pull the "name" field if present.
            if let Some(name) = call.get("name").and_then(|v| v.as_str()) {
                *counts.entry(name.to_string()).or_default() += 1;
            }
        }
    }
    if counts.is_empty() {
        return "none".to_string();
    }
    counts
        .iter()
        .map(|(name, n)| format!("{name} ({n})"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn status_word(status: &GrubRunStatus) -> &'static str {
    match status {
        GrubRunStatus::Completed => "completed",
        GrubRunStatus::MaxIterations => "max_iterations (exhausted budget)",
        GrubRunStatus::Cancelled => "cancelled",
        GrubRunStatus::Failed => "failed",
    }
}

/// Truncate a string to `cap` chars, appending an ellipsis marker when cut.
fn truncate_str(s: &str, cap: usize) -> String {
    let (out, truncated) = truncate_str_mark(s, cap);
    if truncated {
        format!("{out}…[truncated]")
    } else {
        out
    }
}

/// Truncate to `cap` chars, returning the text and whether truncation happened.
/// Marker-free by design: [`truncate_str`] appends the `…[truncated]` marker,
/// so adding one here would double it.
fn truncate_str_mark(s: &str, cap: usize) -> (String, bool) {
    if s.chars().count() <= cap {
        return (s.to_string(), false);
    }
    let truncated: String = s.chars().take(cap).collect();
    (truncated, true)
}

fn sha_short(sha: &str) -> String {
    sha.chars().take(12).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    // ---- summarize_for_big_brain tests ----

    use crate::swarm::{
        GrubBlockedReport, GrubRunResult, SwarmArtifactSummary, TrajectoryStepSummary,
    };

    #[test]
    fn an_interrupted_child_reports_durable_numbers_not_zeros() {
        // A child whose run future was dropped has no trajectory, but the
        // orchestrator backfills what its durable run recorded. The digest must
        // show that: a "0 total / steps: 0" pair reads as "it never started",
        // which is exactly how a 26-tool-call write child was misread as a
        // startup hang (live 2026-11-28).
        let mut child = completed_child_with_work();
        child.status = GrubRunStatus::Failed;
        child.steps.clear();
        child.step_count = 13;
        child.prompt_tokens = 361_424;
        child.completion_tokens = 9_800;
        child.total_tokens = 371_224;
        let digest = summarize_for_big_brain(&[child], 1);
        assert!(digest.contains("tokens: 371224 total"), "{digest}");
        assert!(digest.contains("steps: 13"), "{digest}");
        assert!(
            digest.contains("durable run"),
            "the digest says where the count came from: {digest}"
        );

        // Nothing recoverable: say unknown instead of printing a zero that
        // looks like a measured fact.
        let mut unknown = completed_child_with_work();
        unknown.status = GrubRunStatus::Failed;
        unknown.steps.clear();
        unknown.step_count = 0;
        unknown.prompt_tokens = 0;
        unknown.completion_tokens = 0;
        unknown.total_tokens = 0;
        let digest = summarize_for_big_brain(&[unknown], 1);
        assert!(digest.contains("tokens: unknown"), "{digest}");
        assert!(digest.contains("steps: unknown"), "{digest}");
    }

    /// A failed child's steps are the durable tail of a longer run: the count
    /// is the run's, the tool list is the window, and the digest has to say
    /// which is which — a partial tool count read as the child's whole history
    /// is a lie the planner then plans around.
    #[test]
    fn a_partial_step_window_names_the_window() {
        let mut child = completed_child_with_work();
        child.status = GrubRunStatus::Failed;
        child.step_count = 38;
        child.steps.truncate(2);

        let digest = summarize_for_big_brain(&[child], 1);

        assert!(
            digest.contains("steps: 38 (tools used, last 2:"),
            "{digest}"
        );
        assert!(digest.contains("workspace (1)"), "{digest}");
    }

    /// A child result with a realistic trajectory: several steps, tool calls
    /// with name+args, a final answer, changed files, and a captured artifact.
    fn completed_child_with_work() -> GrubRunResult {
        let step = |iteration: usize, tool_name: &str| -> TrajectoryStepSummary {
            TrajectoryStepSummary {
                iteration,
                llm_content: format!("step {} content", iteration),
                finish_reason: Some("tool_calls".to_string()),
                tool_calls: vec![serde_json::json!({
                    "id": format!("call-{iteration}"),
                    "name": tool_name,
                    "arguments": {"path": "src/lib.rs", "content": "fn main() {}"}
                })],
                tool_results: vec![serde_json::json!({
                    "tool_name": tool_name,
                    "output": "the entire file body which is very long and would blow up context \
                               if included verbatim in the Big Brain summary across multiple \
                               waves of a swarm run with many children each producing multi-KB \
                               tool results",
                    "error": null
                })],
                llm_reasoning: Some("thinking about the task".to_string()),
                prompt_tokens: 100,
                completion_tokens: 50,
                total_tokens: 150,
            }
        };
        GrubRunResult {
            session_id: "child-1".to_string(),
            specialist: "grug-fast".to_string(),
            task: "implement the retry helper".to_string(),
            status: GrubRunStatus::Completed,
            final_response: Some(
                "Done. Added src/retry.rs with a jittered-backoff retry loop and wired it into \
                 the client. All tests pass."
                    .to_string(),
            ),
            final_reasoning: None,
            error: None,
            blocked: None,
            step_count: 0,
            changed_files: vec!["src/retry.rs".to_string(), "src/client.rs".to_string()],
            artifact: Some(SwarmArtifactSummary {
                status: "captured".to_string(),
                changed_file_count: 2,
                insertions: 45,
                deletions: 3,
                child_index: Some(1),
                commit_sha: Some("abc123def456789".to_string()),
                ref_name: Some("refs/oxagent/swarm/run-1/1".to_string()),
                pr_url: None,
            }),
            steps: vec![
                step(1, "workspace"),
                step(2, "workspace_patch"),
                step(3, "process_exec"),
            ],
            prompt_tokens: 300,
            completion_tokens: 150,
            total_tokens: 450,
        }
    }

    #[test]
    fn blocked_child_digest_renders_the_protocol_lines() {
        // A blocked child's report is the planner's re-delegation input: the
        // three lines render above the raw answer, full and compact tier
        // alike (segment caps differ, presence does not).
        let mut child = completed_child_with_work();
        child.status = GrubRunStatus::MaxIterations;
        child.blocked = Some(GrubBlockedReport {
            finished: "helper + tests done".to_string(),
            remaining: "the docs pass".to_string(),
            next_step: "one docs-only child".to_string(),
        });
        let summary = summarize_for_big_brain(std::slice::from_ref(&child), 1);
        assert!(
            summary.contains("blocked — finished: helper + tests done"),
            "{summary}"
        );
        assert!(
            summary.contains("blocked — remaining: the docs pass"),
            "{summary}"
        );
        assert!(
            summary.contains("blocked — next: one docs-only child"),
            "{summary}"
        );

        // The compact (wave ≥ 2) tier keeps the lines, harder caps only.
        let compact = summarize_for_big_brain(std::slice::from_ref(&child), 2);
        assert!(
            compact.contains("blocked — remaining: the docs pass"),
            "{compact}"
        );
    }

    #[test]
    fn summary_is_compact_and_omits_full_step_bodies() {
        // The whole point: the summary must NOT include the multi-KB tool-result
        // bodies or the per-step llm_content. Those live in the receipt.
        let results = vec![completed_child_with_work()];
        let summary = summarize_for_big_brain(&results, 1);

        // Sanity: the summary is much smaller than the raw serialized result
        // would be (the tool-result body alone is ~300 chars; the full JSON is
        // easily 1.5KB+). The summary should be well under that.
        let full_json = serde_json::to_string(&results).unwrap();
        assert!(
            summary.len() < full_json.len(),
            "summary ({}) should be smaller than full JSON ({}); it was bigger",
            summary.len(),
            full_json.len()
        );

        // The compact fields the Big Brain needs are present...
        assert!(summary.contains("Child 1"), "child index header: {summary}");
        assert!(summary.contains("grug-fast"), "specialist: {summary}");
        assert!(summary.contains("completed"), "status: {summary}");
        assert!(summary.contains("src/retry.rs"), "changed file: {summary}");
        assert!(summary.contains("450 total"), "token total: {summary}");
        assert!(
            summary.contains("child_index (for swarm_apply): 1"),
            "apply index must be preserved: {summary}"
        );

        // ...but the bulky per-step bodies are NOT.
        assert!(
            !summary.contains("the entire file body which is very long"),
            "tool-result body must not leak into the summary"
        );
        assert!(
            !summary.contains("step 1 content"),
            "per-step llm_content must not leak into the summary"
        );
        assert!(
            !summary.contains("thinking about the task"),
            "per-step reasoning must not leak into the summary"
        );
    }

    #[test]
    fn summary_includes_tool_name_breakdown_not_results() {
        // The Big Brain should see WHAT each child did (read, patched, ran a
        // command) via a name+count breakdown — not the full results.
        let results = vec![completed_child_with_work()];
        let summary = summarize_for_big_brain(&results, 1);
        assert!(
            summary.contains("workspace (1)"),
            "tool-name breakdown: {summary}"
        );
        assert!(
            summary.contains("workspace_patch (1)"),
            "tool-name breakdown: {summary}"
        );
        assert!(
            summary.contains("process_exec (1)"),
            "tool-name breakdown: {summary}"
        );
        assert!(summary.contains("steps: 3"), "step count: {summary}");
    }

    #[test]
    fn summary_truncates_long_final_answers() {
        // A child that dumped a multi-KB blob into its final text must be
        // truncated, with a marker and a pointer to the full text.
        let mut child = completed_child_with_work();
        child.final_response = Some("X".repeat(SUMMARY_FINAL_ANSWER_CAP * 3));
        let session_id = child.session_id.clone();
        let summary = summarize_for_big_brain(&[child], 1);
        assert!(
            summary.contains("final_answer (truncated)"),
            "long final answer must be marked truncated: {summary}"
        );
        assert!(
            summary.contains(&format!(
                "full_answer: session {session_id} — agent_flight_receipts.final_response"
            )),
            "a truncated answer must point at the full text on its receipt: {summary}"
        );
    }

    #[test]
    fn a_fitting_answer_carries_no_receipt_pointer() {
        // The pointer costs a line per child, so it appears only when the
        // answer was actually cut.
        let child = completed_child_with_work();
        let summary = summarize_for_big_brain(&[child], 1);
        assert!(!summary.contains("full_answer:"), "{summary}");
    }

    #[test]
    fn summary_truncates_long_changed_file_lists() {
        // A child that touched hundreds of files gets a capped list with a
        // "... and N more" continuation pointing at the receipt.
        let mut child = completed_child_with_work();
        child.changed_files = (0..(SUMMARY_CHANGED_FILES_CAP + 10))
            .map(|i| format!("src/file{i}.rs"))
            .collect();
        let summary = summarize_for_big_brain(&[child], 1);
        assert!(
            summary.contains("... and 10 more"),
            "long file list must be capped + continued: {summary}"
        );
    }

    #[test]
    fn summary_surfaces_failed_child_error() {
        // A failed child's error string is more useful than its (likely empty)
        // final answer — surface it so the Big Brain can report/compare.
        let child = GrubRunResult {
            status: GrubRunStatus::Failed,
            error: Some("LLM returned 503 mid-run".to_string()),
            final_response: None,
            ..completed_child_with_work()
        };
        let summary = summarize_for_big_brain(&[child], 1);
        assert!(summary.contains("failed"), "status: {summary}");
        assert!(
            summary.contains("LLM returned 503 mid-run"),
            "error string must surface: {summary}"
        );
    }

    #[test]
    fn digest_carries_a_resume_hint_for_unfinished_children_only() {
        // F-SWARM-09 acceptance: the digest tells the planner which children
        // are continuable and with what id — Kimi's `<resume_hint>`. It must
        // appear for a child that exhausted its budget or failed, in BOTH
        // tiers (a resume is a later-wave move, and later waves render
        // compact), and must not appear — nor leak the session id — for a
        // completed child.
        let mut exhausted = completed_child_with_work();
        exhausted.status = GrubRunStatus::MaxIterations;
        exhausted.session_id = "child-77".to_string();
        let mut failed = completed_child_with_work();
        failed.status = GrubRunStatus::Failed;
        failed.session_id = "child-88".to_string();

        for wave in [1, 2] {
            for child in [&exhausted, &failed] {
                let summary = summarize_for_big_brain(std::slice::from_ref(child), wave);
                let expected = format!(
                    "resume_hint: continue this child with swarm_spawn {{\"resume\": [\"{}\"]}}",
                    child.session_id
                );
                assert!(
                    summary.contains(&expected),
                    "wave {wave} digest must carry the hint with the id: {summary}"
                );
            }
        }

        let done = completed_child_with_work();
        let summary = summarize_for_big_brain(std::slice::from_ref(&done), 1);
        assert!(
            !summary.contains("resume_hint"),
            "a completed child has nothing to continue: {summary}"
        );
        assert!(
            !summary.contains(&done.session_id),
            "no session-id surface for finished children: {summary}"
        );
    }

    #[test]
    fn digest_carries_the_pull_request_url_when_published() {
        // F-SWARM-12 acceptance: under PR fan-out the URL is the planner's
        // reporting surface — it must ride the artifact block in BOTH tiers
        // (reporting a PR is a later-wave move too), and stay absent without
        // one.
        let mut child = completed_child_with_work();
        child.artifact.as_mut().unwrap().pr_url =
            Some("https://github.com/acme/widget/pull/41".to_string());
        for wave in [1, 2] {
            let summary = summarize_for_big_brain(std::slice::from_ref(&child), wave);
            assert!(
                summary.contains("pull_request: https://github.com/acme/widget/pull/41"),
                "wave {wave} digest must carry the PR url: {summary}"
            );
        }
        let unpublished = completed_child_with_work();
        let summary = summarize_for_big_brain(std::slice::from_ref(&unpublished), 1);
        assert!(!summary.contains("pull_request"), "{summary}");
    }

    #[test]
    fn summary_for_empty_results_is_safe() {
        // An empty result list (shouldn't happen — the tool rejects empty tasks
        // — but the builder must not panic).
        let summary = summarize_for_big_brain(&[], 1);
        assert!(summary.contains("0 child result"));
    }

    #[test]
    fn coverage_rollup_counts_completed_and_names_the_gaps() {
        // A partial wave must open with the count and one line per
        // uncompleted child, so a planner integrating many results cannot
        // skim past a gap and report the wave as done.
        let failed = {
            let mut child = completed_child_with_work();
            child.status = GrubRunStatus::Failed;
            child.error = Some("LLM 502 after 3 retries".to_string());
            child
        };
        let exhausted = {
            let mut child = completed_child_with_work();
            child.status = GrubRunStatus::MaxIterations;
            child.error = None;
            child.specialist = "grug-deep".to_string();
            child
        };
        let summary = summarize_for_big_brain(&[completed_child_with_work(), failed, exhausted], 1);

        assert!(
            summary.contains("Coverage: 1/3 children completed; the wave is INCOMPLETE:"),
            "coverage header with the honest count: {summary}"
        );
        assert!(
            summary.contains("- Child 2 (failed): LLM 502 after 3 retries"),
            "failed child named with its error: {summary}"
        );
        assert!(
            summary.contains(
                "- Child 3 (max_iterations (exhausted budget)): no error recorded — read this child's final answer for what was left undone"
            ),
            "budget-exhausted child points at its final answer: {summary}"
        );
    }

    #[test]
    fn coverage_rollup_all_completed_is_one_clean_line() {
        let summary = summarize_for_big_brain(
            &[completed_child_with_work(), completed_child_with_work()],
            1,
        );
        assert!(
            summary.contains("Coverage: 2/2 children completed.\n"),
            "full-coverage wave stays one line: {summary}"
        );
        assert!(
            !summary.contains("INCOMPLETE"),
            "no gap warning when every child finished: {summary}"
        );
    }

    #[test]
    fn coverage_rollup_truncates_a_runaway_error_string() {
        let mut failed = completed_child_with_work();
        failed.status = GrubRunStatus::Failed;
        failed.error = Some("E".repeat(COMPACT_ERROR_CAP * 4));
        let summary = summarize_for_big_brain(std::slice::from_ref(&failed), 2);
        let coverage = summary
            .lines()
            .find(|line| line.starts_with("- Child 1"))
            .expect("uncompleted child listed in the coverage rollup");
        assert!(
            coverage.chars().count() < COMPACT_ERROR_CAP + 120,
            "coverage reason stays bounded: {coverage}"
        );
        assert!(coverage.ends_with("…[truncated]"), "{coverage}");
    }

    #[test]
    fn summary_preserves_apply_identifiers_for_swarm_apply() {
        // The swarm_apply tool keys off child_index + commit_sha surfaced in the
        // artifact summary. These MUST survive into the Big-Brain-facing text
        // or apply breaks.
        let results = vec![completed_child_with_work()];
        let summary = summarize_for_big_brain(&results, 1);
        assert!(summary.contains("child_index (for swarm_apply): 1"));
        assert!(summary.contains("commit: abc123def456"));
    }

    #[test]
    fn summary_handles_child_with_no_tools() {
        // A read-only child that only produced text (no tool calls) renders a
        // "none" tool breakdown rather than an empty parenthetical. It still has
        // a step — a completed child always does — so this is the trajectory
        // path, not the interrupted-child "unknown" path.
        let mut child = completed_child_with_work();
        child.steps = vec![TrajectoryStepSummary {
            iteration: 0,
            llm_content: "Answered in prose; no tools needed.".to_string(),
            finish_reason: Some("stop".to_string()),
            tool_calls: Vec::new(),
            tool_results: Vec::new(),
            llm_reasoning: None,
            prompt_tokens: 100,
            completion_tokens: 50,
            total_tokens: 150,
        }];
        child.step_count = 1;
        let summary = summarize_for_big_brain(&[child], 1);
        assert!(summary.contains("tools used: none"), "summary: {summary}");
    }

    #[test]
    fn wave_one_digest_carries_the_full_answer_and_artifact_block() {
        // Wave 1 is the full tier: the (capped) complete answer and the
        // artifact block are the planner's primary integration input.
        let results = vec![completed_child_with_work()];
        let summary = summarize_for_big_brain(&results, 1);
        assert!(
            summary.contains("Done. Added src/retry.rs"),
            "wave 1 keeps the full answer: {summary}"
        );
        assert!(
            summary.contains("child_index (for swarm_apply): 1"),
            "wave 1 keeps the artifact block: {summary}"
        );
    }

    #[test]
    fn later_wave_digests_compact_answers_but_keep_artifact_blocks_verbatim() {
        // The `swarm_apply` contract pin: from wave 2 the answer compacts to a
        // one-liner and changed files become paths-only, but the artifact
        // block renders identically to wave 1 — swarm_apply resolves children
        // by child_index + commit, so that block is a contract, not prose.
        let wave1 = completed_child_with_work();
        let mut wave2_child = completed_child_with_work();
        wave2_child.final_response = Some(format!(
            "Done. The verification command `cargo test` passed with 12 green tests. \
             I also refactored two helpers and updated the docs, then re-ran the whole \
             suite to confirm nothing else broke, and finally tidied the imports across \
             the three modules I touched before committing and pushing the branch. {} \
             follow-up notes for whoever picks up the integration work.",
            "Detail line. ".repeat(60)
        ));
        let w1_summary = summarize_for_big_brain(std::slice::from_ref(&wave1), 1);
        let w2_summary = summarize_for_big_brain(std::slice::from_ref(&wave2_child), 2);

        // Compact tier: the answer is one line (no newline follows the label),
        // under the cap, and marked truncated when the source was longer. The
        // tail of the source (past the cap) must be gone.
        assert!(
            !w2_summary.contains("follow-up notes for whoever picks up"),
            "wave 2+ must not carry the full answer tail: {w2_summary}"
        );
        assert!(
            w2_summary.contains("final_answer (truncated):"),
            "a long multi-line answer is collapsed and marked: {w2_summary}"
        );
        assert!(
            w2_summary.contains(&format!(
                "full_answer: session {} — agent_flight_receipts.final_response",
                wave2_child.session_id
            )),
            "a compact-tier truncated answer points at its receipt: {w2_summary}"
        );
        let answer_line = w2_summary
            .lines()
            .find(|line| line.starts_with("final_answer"))
            .expect("one-line answer present");
        assert!(
            answer_line.chars().count() <= COMPACT_ANSWER_CAP + "final_answer (truncated): ".len(),
            "one-line answer stays under the cap: {answer_line}"
        );
        // Artifact block byte-identical across tiers.
        let artifact_of = |text: &str| -> String {
            text.lines()
                .skip_while(|line| !line.starts_with("artifact:"))
                .take_while(|line| line.starts_with("artifact:") || line.starts_with("  "))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert_eq!(
            artifact_of(&w1_summary),
            artifact_of(&w2_summary),
            "the swarm_apply artifact block must render identically in both tiers"
        );
    }

    #[test]
    fn task_echo_is_capped_in_both_tiers() {
        // The echo exists for correlation, not rereading: an epic task body
        // must not re-bill on every later wave. Both tiers cap it with a
        // marker.
        let mut child = completed_child_with_work();
        child.task = format!("implement the retry helper — {}", "x".repeat(2000));
        let w1 = summarize_for_big_brain(&[child.clone()], 1);
        let w2 = summarize_for_big_brain(&[child], 2);
        for summary in [w1, w2] {
            assert!(
                summary.contains("task (truncated):"),
                "task echo capped with a marker: {summary}"
            );
            let echo_line = summary
                .lines()
                .find(|line| line.starts_with("task"))
                .expect("task echo present");
            assert!(
                echo_line.chars().count() < SUMMARY_TASK_ECHO_CAP + "task (truncated): ".len() + 20,
                "echo stays near the cap: {echo_line}"
            );
        }
    }

    #[test]
    fn three_child_wave_two_digest_stays_under_6k_chars() {
        // The digest size budget: a full 3-child compact-tier wave must fit a
        // small model's tool-result budget with headroom. Three realistic
        // children with verbose answers land far under 6k.
        let children: Vec<GrubRunResult> = (0..3)
            .map(|i| {
                let mut child = completed_child_with_work();
                child.specialist = format!("grug-{i}");
                child.final_response = Some("x".repeat(3000));
                child.changed_files = (0..30).map(|j| format!("src/file{i}-{j}.rs")).collect();
                child
            })
            .collect();
        let summary = summarize_for_big_brain(&children, 2);
        assert!(
            summary.len() < 6 * 1024,
            "3-child wave-2 digest must stay under 6k chars, was {}",
            summary.len()
        );
    }
}
