//! Build a [`ConsultResult`] from a finished Big-Brain consult trajectory.
//!
//! Mirrors `swarm::result` but trimmed: a consult has no artifact summary and
//! no apply identifiers (the Big Brain ran on the Small Brain's own workspace,
//! so any changes are already on the Small Brain's working tree — we only
//! surface the list of changed files so the Small Brain knows where to look).

use agent::{TrajectoryRecord, TrajectoryStep};
use shared::consult::{ConsultResult, ConsultStatus};
use shared::swarm::TrajectoryStepSummary;

/// Summarize one Big-Brain OxLoop iteration for the Small Brain. Tool calls and
/// tool results are serialized to JSON values so the wire shape stays stable
/// even if the agent crate's internal `ToolCall` / `ToolResult` structs change.
fn summarize_step(step: &TrajectoryStep) -> TrajectoryStepSummary {
    TrajectoryStepSummary {
        iteration: step.iteration,
        llm_content: step.llm_content.clone(),
        finish_reason: step.finish_reason.clone(),
        tool_calls: step
            .tool_calls
            .iter()
            .map(serde_json::to_value)
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap_or_default(),
        tool_results: step
            .tool_results
            .iter()
            .map(serde_json::to_value)
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap_or_default(),
        llm_reasoning: step.llm_reasoning.clone(),
        prompt_tokens: step.prompt_tokens,
        completion_tokens: step.completion_tokens,
        total_tokens: step.total_tokens,
    }
}

/// Build the wire result from a finished Big-Brain consult run.
///
/// `changed_files` is captured by the broker from `git::dirty_files` on the
/// shared workspace **after** the Big Brain's turn — for `workspace_write`
/// consults only, so the Small Brain sees what the Big Brain drafted. Empty
/// for `read_only` consults and failed runs. `profile` echoes the Big-Brain
/// profile that answered so the Small Brain can attribute the guidance.
pub(crate) fn build_consult_result(
    trajectory: &TrajectoryRecord,
    profile: &str,
    changed_files: Vec<String>,
) -> ConsultResult {
    ConsultResult {
        session_id: trajectory.session_id.clone(),
        profile: profile.to_string(),
        status: ConsultStatus::from_trajectory_status(&trajectory.status),
        final_response: trajectory.final_response.clone(),
        final_reasoning: trajectory.final_reasoning.clone(),
        error: trajectory.error.clone(),
        changed_files,
        steps: trajectory.steps.iter().map(summarize_step).collect(),
        prompt_tokens: trajectory.prompt_tokens,
        completion_tokens: trajectory.completion_tokens,
        total_tokens: trajectory.total_tokens,
        // The broker stamps the per-turn budget from its ledger after building
        // the result; default None here means "unlimited / not enforced".
        budget: None,
        // The broker stamps a note when the parent workspace resolution fell
        // back (F-28); default None is the normal path.
        workspace_note: None,
    }
}

/// Build a `Failed` result from a consult that errored before producing a
/// trajectory — e.g. the Big-Brain run aborted on an unrecoverable LLM error.
/// Mirrors `swarm::result::build_failed_grub_run_result` so a failed consult
/// degrades gracefully to a `Failed` entry instead of surfacing a raw error
/// to the Small Brain's turn.
pub(crate) fn build_failed_consult_result(
    session_id: &str,
    profile: &str,
    error: &shared::error::Error,
) -> ConsultResult {
    let message = error.to_string();
    ConsultResult {
        session_id: session_id.to_string(),
        profile: profile.to_string(),
        status: ConsultStatus::Failed,
        final_response: Some(format!("Big Brain consult failed: {message}")),
        final_reasoning: None,
        error: Some(message),
        changed_files: Vec::new(),
        steps: Vec::new(),
        prompt_tokens: 0,
        completion_tokens: 0,
        total_tokens: 0,
        budget: None,
        workspace_note: None,
    }
}

/// Build a [`ConsultResult`] for a consult that exceeded the configured
/// `max_turn_seconds` wall-clock bound. Distinct from
/// `Failed` — a timed-out run was making progress (or hung) rather than
/// erroring, so the Small Brain gets a clear signal to retry or proceed
/// without the reach-up.
pub(crate) fn build_timeout_consult_result(
    session_id: &str,
    profile: &str,
    seconds: u64,
) -> ConsultResult {
    ConsultResult {
        session_id: session_id.to_string(),
        profile: profile.to_string(),
        status: ConsultStatus::Timeout,
        final_response: Some(format!("Big Brain consult timed out after {seconds}s")),
        final_reasoning: None,
        error: Some(format!("consult exceeded max_turn_seconds ({seconds}s)")),
        changed_files: Vec::new(),
        steps: Vec::new(),
        prompt_tokens: 0,
        completion_tokens: 0,
        total_tokens: 0,
        budget: None,
        workspace_note: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent::TrajectoryRecord;
    use shared::consult::ConsultStatus;

    fn blank_trajectory(status: &str) -> TrajectoryRecord {
        let mut t = TrajectoryRecord::new(
            "consult-session".to_string(),
            "consult",
            None,
            "how do I retry?",
            "big-brain-model",
            None,
        );
        t.status = status.to_string();
        t.final_response = Some("use jittered backoff".to_string());
        t
    }

    #[test]
    fn build_result_maps_status_and_echoes_profile() {
        let trajectory = blank_trajectory("completed");
        let result = build_consult_result(&trajectory, "big-brain", vec![]);
        assert_eq!(result.status, ConsultStatus::Completed);
        assert_eq!(result.profile, "big-brain");
        assert_eq!(result.session_id, "consult-session");
        assert_eq!(
            result.final_response.as_deref(),
            Some("use jittered backoff")
        );
        // The changed-files echo rides the same call.
        let with_files = build_consult_result(
            &blank_trajectory("completed"),
            "big-brain",
            vec!["src/retry.rs".to_string()],
        );
        assert_eq!(with_files.changed_files, vec!["src/retry.rs".to_string()]);
    }

    #[test]
    fn failed_result_carries_error() {
        let error = shared::error::Error::Llm("connection reset".to_string());
        let result = build_failed_consult_result("s1", "big-brain", &error);
        assert_eq!(result.status, ConsultStatus::Failed);
        assert_eq!(result.profile, "big-brain");
        assert!(result
            .error
            .as_deref()
            .unwrap()
            .contains("connection reset"));
        assert!(result
            .final_response
            .as_deref()
            .unwrap()
            .contains("Big Brain consult failed"));
        assert!(result.steps.is_empty());
    }

    #[test]
    fn timeout_result_carries_timeout_status_and_message() {
        // a timed-out consult surfaces a distinct Timeout
        // status (not Failed) and names the bound so the Small Brain knows
        // the reach-up hung rather than errored.
        let result = build_timeout_consult_result("consult-session", "big-brain", 300);
        assert_eq!(result.status, ConsultStatus::Timeout);
        assert_eq!(result.profile, "big-brain");
        assert_eq!(result.session_id, "consult-session");
        assert!(result.final_response.as_deref().unwrap().contains("300s"));
        assert!(result.error.as_deref().unwrap().contains("300s"));
        assert!(result.steps.is_empty());
    }

    /// F-28: builders default the workspace note to None (the normal path) and
    /// the broker stamps it afterwards — the field must round-trip on the wire
    /// and serialize out when absent.
    #[test]
    fn workspace_note_defaults_none_and_round_trips_when_stamped() {
        let mut result = build_consult_result(&blank_trajectory("completed"), "big-brain", vec![]);
        assert!(result.workspace_note.is_none());
        assert!(
            !serde_json::to_string(&result)
                .unwrap()
                .contains("workspace_note"),
            "None note must serialize out"
        );
        result.workspace_note = Some("profile workspace fallback".to_string());
        let json = serde_json::to_string(&result).unwrap();
        assert!(json.contains("profile workspace fallback"));
        let back: ConsultResult = serde_json::from_str(&json).unwrap();
        assert_eq!(
            back.workspace_note.as_deref(),
            Some("profile workspace fallback")
        );
        let failed = build_failed_consult_result(
            "s1",
            "big-brain",
            &shared::error::Error::Agent("boom".to_string()),
        );
        assert!(failed.workspace_note.is_none());
        let timed_out = build_timeout_consult_result("s1", "big-brain", 1);
        assert!(timed_out.workspace_note.is_none());
    }
}
