//! Why a tool call failed — the cause a failed call carries.
//!
//! A failed call is not one thing. The platform's own refusals (the
//! "Tool error:" family) say the call was turned away before it did
//! anything: the model's arguments were ill-formed, or the platform's
//! policy refused the request. Every other failed call is a call that ran
//! and reported a failure — the tool worked, the work did not.
//!
//! The distinction decides who owns a cell's failure. A call the
//! environment refused is not the model's miss, and booking it on the
//! model ranks a model against a broken sandbox. The classifier reads the
//! receipt's error text and names the cause; a text that names none of
//! them stays `unknown`, because the instrument does not guess.
//!
//! The asymmetry is deliberate: the environment is blamed only when the
//! text says so. Everything else is the model's by default, so a cell is
//! never handed to the harness on a hunch.

use memory::FlightReceipt;

/// The model's call was not accepted: the tool would not take what the
/// model sent.
pub const CAUSE_MODEL_ERROR: &str = "model_error";
/// The platform or the machine refused the call.
pub const CAUSE_ENVIRONMENT_REFUSAL: &str = "environment_refusal";
/// The call was made and did not succeed, and the text names no refusal on
/// either side — the work failed.
pub const CAUSE_WORK_FAILED: &str = "work_failed";
/// There is no failure text to read.
pub const CAUSE_UNKNOWN: &str = "unknown";

/// The words the environment uses when it turns a call away. Matched
/// case-insensitively anywhere in the text, because the refusal comes
/// from whichever layer refused (the path policy, the sandbox, the
/// approval broker, the machine).
const ENVIRONMENT_MARKERS: [&str; 18] = [
    "permission denied",
    "operation not permitted",
    "access denied",
    "read-only file system",
    "is masked",
    "denied by the sandbox",
    "sandbox denied",
    "plan mode is active",
    "not allowed for this run",
    "not available in this session",
    "denied by the operator",
    "approval denied",
    "all configured providers failed",
    "connection refused",
    "connection reset",
    "network is unreachable",
    "no provider is available",
    "provider is unavailable",
];

/// The words the platform uses when the MODEL's call is what it refused:
/// malformed arguments, an unknown tool, a rejected flag, a path that is
/// not there, an anchor that does not match.
const MODEL_MARKERS: [&str; 9] = [
    "invalid params for",
    "is not available. did you mean",
    "must be a plain command name",
    "is not allowed for",
    "contains blocked pattern",
    "requires old_string and new_string to differ",
    "update text was not found",
    "does not exist in workspace",
    "unknown tool",
];

/// How many failed calls a cell records by name. The counts always carry
/// the full number; the list is the sample that names the tools.
pub const MAX_RECORDED_CALLS: usize = 20;

/// The cause of a failed call, read from the receipt's error text.
///
/// `None`/empty text yields [`CAUSE_UNKNOWN`]: there is nothing to read,
/// and the instrument does not guess.
pub fn classify(text: Option<&str>) -> &'static str {
    let Some(text) = text.map(str::trim).filter(|text| !text.is_empty()) else {
        return CAUSE_UNKNOWN;
    };
    let lower = text.to_ascii_lowercase();
    if ENVIRONMENT_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
    {
        return CAUSE_ENVIRONMENT_REFUSAL;
    }
    if MODEL_MARKERS.iter().any(|marker| lower.contains(marker)) {
        return CAUSE_MODEL_ERROR;
    }
    CAUSE_WORK_FAILED
}

/// The phrase a human reads beside a cause: what the cause means for the
/// cell that carries it.
pub fn describe(cause: &str) -> &'static str {
    match cause {
        CAUSE_MODEL_ERROR => "the model's call was not accepted",
        CAUSE_ENVIRONMENT_REFUSAL => "the environment refused the call",
        CAUSE_WORK_FAILED => "the call ran and the work failed",
        _ => "the failure names no cause",
    }
}

/// The failed calls of a receipt, each with its cause, and the count per
/// cause.
#[derive(Debug, Default, Clone)]
pub struct ToolFailures {
    /// The count per cause, one entry per cause the receipt holds.
    pub counts: Vec<(&'static str, usize)>,
    /// The failed calls with their cause, oldest first, capped at
    /// [`MAX_RECORDED_CALLS`].
    pub calls: Vec<(String, &'static str)>,
}

impl ToolFailures {
    /// The number of failed calls the receipt holds.
    pub fn total(&self) -> usize {
        self.counts.iter().map(|(_, count)| count).sum()
    }
}

/// Read the failed calls of a receipt: the cause of each, and the count
/// per cause.
pub fn summarize(receipt: &FlightReceipt) -> ToolFailures {
    let mut failures = ToolFailures::default();
    for call in receipt
        .tool_calls
        .iter()
        .filter(|call| call.success == Some(false))
    {
        let cause = classify(call.result_text.as_deref());
        match failures.counts.iter_mut().find(|(name, _)| *name == cause) {
            Some((_, count)) => *count += 1,
            None => failures.counts.push((cause, 1)),
        }
        if failures.calls.len() < MAX_RECORDED_CALLS {
            failures.calls.push((call.tool_name.clone(), cause));
        }
    }
    failures.counts.sort_by(|left, right| left.0.cmp(right.0));
    failures
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ill_formed_call_is_the_models() {
        let text = "Error: Tool error: Invalid params for process_exec: missing field `command`";
        assert_eq!(classify(Some(text)), CAUSE_MODEL_ERROR);
    }

    #[test]
    fn an_unknown_tool_is_the_models() {
        let text = "Error: Tool error: Tool 'edit_file' is not available. Did you mean `edit`?";
        assert_eq!(classify(Some(text)), CAUSE_MODEL_ERROR);
    }

    #[test]
    fn a_rejected_flag_is_the_models() {
        let text = "Error: Tool error: Flag '-C' is not allowed for 'git'";
        assert_eq!(classify(Some(text)), CAUSE_MODEL_ERROR);
    }

    #[test]
    fn a_masked_path_is_the_environment() {
        let text = "Error: Tool error: Path '/Users/x/.oxagent/config.toml' is masked (operator \
                   credentials/state) — not readable";
        assert_eq!(classify(Some(text)), CAUSE_ENVIRONMENT_REFUSAL);
    }

    #[test]
    fn a_gated_off_tool_is_the_environment() {
        let text = "Error: Tool error: Skill 'deep-research' is not allowed for this run";
        assert_eq!(classify(Some(text)), CAUSE_ENVIRONMENT_REFUSAL);
    }

    #[test]
    fn a_permission_denial_is_the_environment() {
        let text = "cargo: Permission denied (os error 13)";
        assert_eq!(classify(Some(text)), CAUSE_ENVIRONMENT_REFUSAL);
    }

    #[test]
    fn a_command_that_ran_and_failed_is_work() {
        let text = "error[E0308]: mismatched types";
        assert_eq!(classify(Some(text)), CAUSE_WORK_FAILED);
    }

    #[test]
    fn a_missing_file_in_a_command_output_is_work() {
        // The call RAN: the command's own output is not the platform
        // refusing the call, so the failure is the work's.
        let text = "cat: no such file or directory";
        assert_eq!(classify(Some(text)), CAUSE_WORK_FAILED);
    }

    #[test]
    fn no_text_is_unknown() {
        assert_eq!(classify(None), CAUSE_UNKNOWN);
        assert_eq!(classify(Some("   ")), CAUSE_UNKNOWN);
    }

    #[test]
    fn the_environment_marker_wins_over_the_model_marker() {
        // "is not allowed for this run" is the environment's gate; the
        // model's marker "is not allowed for" is a prefix of it.
        let text = "Error: Tool error: Skill 'x' is not allowed for this run";
        assert_eq!(classify(Some(text)), CAUSE_ENVIRONMENT_REFUSAL);
    }

    #[test]
    fn the_summary_counts_every_cause() {
        let receipt = FlightReceipt {
            receipt_id: "rc-1".to_string(),
            kind: "benchmark".to_string(),
            run_id: "run-1".to_string(),
            session_id: "s".to_string(),
            thread_id: "s".to_string(),
            route_mode: None,
            requested_agent: None,
            selected_agent: None,
            status: "completed".to_string(),
            outcome_reason: None,
            channel: None,
            user_id: None,
            model: None,
            trigger: None,
            workspace_path: None,
            branch_name: None,
            base_revision: None,
            head_revision: None,
            started_at: None,
            finished_at: None,
            duration_ms: None,
            total_tool_calls: 3,
            verification_count: 0,
            verification_failed_count: 0,
            approval_count: 0,
            approval_denied_count: 0,
            changed_file_count: 0,
            changes_diff: None,
            final_response: None,
            final_reasoning: None,
            error: None,
            summary: None,
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            metadata: serde_json::json!({}),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            tool_calls: vec![
                call(
                    "swarm_spawn",
                    Some(false),
                    Some("Error: Tool error: not allowed for this run"),
                ),
                call("read", Some(false), Some("Invalid params for read")),
                call("edit", Some(false), Some("error[E0308]: mismatched types")),
                call("grep", Some(true), Some("ok")),
            ],
            command_approvals: Vec::new(),
            verifications: Vec::new(),
            files: Vec::new(),
            events: Vec::new(),
            skills: Vec::new(),
        };
        let failures = summarize(&receipt);
        assert_eq!(failures.total(), 3, "only the failed calls count");
        assert_eq!(failures.calls.len(), 3);
        assert_eq!(failures.calls[0].0, "swarm_spawn");
    }

    fn call(
        tool_name: &str,
        success: Option<bool>,
        result_text: Option<&str>,
    ) -> memory::FlightToolCall {
        memory::FlightToolCall {
            receipt_id: "rc-1".to_string(),
            ordinal: 0,
            iteration: Some(0),
            tool_name: tool_name.to_string(),
            arguments: serde_json::json!({}),
            result_text: result_text.map(str::to_string),
            success,
            started_at: None,
            finished_at: None,
        }
    }
}
