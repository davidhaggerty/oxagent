//! Build a [`GrubRunResult`] from a finished small-Brain trajectory.
//!
//! The pool's [`run_to_trajectory_swarm`] hands back the full
//! [`TrajectoryRecord`]; this module flattens it into the wire shape the Big
//! Brain parses, and stamps the changed-files list captured from the worktree
//! before it is torn down.
//!
//! [`run_to_trajectory_swarm`]: ../../agent/fleet/struct.AgentPool.html#method.run_to_trajectory_swarm

use std::path::Path;

use agent::{TrajectoryRecord, TrajectoryStep};
use serde::{Deserialize, Serialize};
use shared::swarm::{
    parse_blocked_report, GrubRunResult, GrubRunStatus, SwarmArtifactSummary, TrajectoryStepSummary,
};

pub use shared::swarm_digest::{summarize_background_child, summarize_for_big_brain};

/// Summarize one OxLoop iteration for the Big Brain. Tool calls and tool
/// results are serialized to JSON values so the wire shape stays stable even
/// if the agent crate's internal `ToolCall` / `ToolResult` structs change.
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

/// Build the wire result from a finished child run.
///
/// `changed_files` is captured by the orchestrator from `git::dirty_files`
/// **before** the worktree is disposed — once torn down the paths are gone.
/// `artifact` is the durable-artifact summary from the host-owned capture
/// step (commit + ref + diff). `None` for read-only children or failed runs.
/// `specialist` and `task` echo the request so the Big Brain can correlate a
/// result with the delegation that produced it.
pub fn build_grub_run_result(
    trajectory: &TrajectoryRecord,
    specialist: &str,
    task: &str,
    changed_files: Vec<String>,
    artifact: Option<SwarmArtifactSummary>,
) -> GrubRunResult {
    GrubRunResult {
        session_id: trajectory.session_id.clone(),
        specialist: specialist.to_string(),
        task: task.to_string(),
        status: GrubRunStatus::from_trajectory_status(&trajectory.status),
        final_response: trajectory.final_response.clone(),
        final_reasoning: trajectory.final_reasoning.clone(),
        error: trajectory.error.clone(),
        changed_files,
        artifact,
        steps: trajectory.steps.iter().map(summarize_step).collect(),
        step_count: trajectory.steps.len(),
        prompt_tokens: trajectory.prompt_tokens,
        completion_tokens: trajectory.completion_tokens,
        total_tokens: trajectory.total_tokens,
        blocked: parse_blocked_report(trajectory.final_response.as_deref()),
    }
}

/// Build a `Failed` result from a child run that errored before producing a
/// trajectory — e.g. the small-Brain run aborted on an unrecoverable LLM error
/// (malformed tool-call arguments past the retry budget, a 5xx, etc.).
///
/// This exists so a single failed child degrades gracefully to a `Failed`
/// entry in the wave's result list instead of aborting the whole wave (and
/// discarding its siblings' completed work). The Big Brain sees the error
/// string via the `error` field and can report it; the orchestrator still
/// emits a `Failed` progress event for the child.
pub fn build_failed_grub_run_result(
    child_session: &str,
    specialist: &str,
    task: &str,
    error: &shared::error::Error,
) -> GrubRunResult {
    let message = error.to_string();
    GrubRunResult {
        session_id: child_session.to_string(),
        specialist: specialist.to_string(),
        task: task.to_string(),
        status: GrubRunStatus::Failed,
        final_response: Some(format!("Child run failed: {message}")),
        final_reasoning: None,
        error: Some(message),
        blocked: None,
        changed_files: Vec::new(),
        artifact: None,
        steps: Vec::new(),
        step_count: 0,
        prompt_tokens: 0,
        completion_tokens: 0,
        total_tokens: 0,
    }
}

/// How many trailing durable steps a failed child's postmortem carries. Enough
/// to see the shape of the attempt (build, patch, build) without re-billing the
/// planner for a whole trajectory it cannot act on.
pub const POSTMORTEM_STEP_WINDOW: usize = 6;

/// Cap on the last tool failure quoted into a failed child's `error` line.
const POSTMORTEM_ERROR_CAP: usize = 240;

/// Rebuild a failed child's trajectory tail from its durable run.
///
/// A child whose run future was dropped (deadline kill, superseded turn) never
/// returns a trajectory, so its digest rendered `steps: 0` and a tool list of
/// "none" — for a child that had been calling tools for 900 seconds. The
/// durable `agent_run_steps` rows hold every iteration; this projects the last
/// [`POSTMORTEM_STEP_WINDOW`] of them onto the wire shape the digest already
/// understands (tool names + failures, no bodies — a full result body would
/// re-inflate the planner's context, which is what the digest exists to avoid).
pub fn steps_from_durable(
    records: &[memory::AgentRunStepRecord],
    window: usize,
) -> Vec<TrajectoryStepSummary> {
    let start = records.len().saturating_sub(window);
    records[start..]
        .iter()
        .map(|record| TrajectoryStepSummary {
            iteration: record.iteration,
            // The model's own text stays out: the planner acts on tool names
            // and failures here, and the full text is on the receipt.
            llm_content: String::new(),
            finish_reason: record.finish_reason.clone(),
            tool_calls: record
                .tool_calls
                .iter()
                .map(|call| {
                    serde_json::json!({
                        "name": call.name,
                        "arguments": call.arguments,
                    })
                })
                .collect(),
            tool_results: record
                .tool_results
                .iter()
                .map(|result| {
                    serde_json::json!({
                        "tool_name": result.tool_name,
                        "error": result.error,
                    })
                })
                .collect(),
            llm_reasoning: None,
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
        })
        .collect()
}

/// The last tool failure recorded in a failed child's durable run, quoted small
/// enough for the digest's `error` line. `None` when every call succeeded —
/// the failure was the harness (deadline, cancellation), not the work.
pub fn last_tool_failure(records: &[memory::AgentRunStepRecord]) -> Option<String> {
    records
        .iter()
        .rev()
        .flat_map(|record| record.tool_results.iter().rev())
        .find_map(|result| result.error.as_deref())
        .map(|error| {
            let one_line = error
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or(error);
            let char_count = one_line.chars().count();
            if char_count > POSTMORTEM_ERROR_CAP {
                let head: String = one_line.chars().take(POSTMORTEM_ERROR_CAP).collect();
                format!("{head}…")
            } else {
                one_line.to_string()
            }
        })
}

/// F-SWARM-08: one wave's decomposition-balance stats, measured in OxLoop
/// iterations (steps). PARL's parallelism reward, adapted to the wave model:
/// within a wave the slowest child gates completion (`critical_child_steps`),
/// so a balanced decomposition (similar step counts) gets the work done in
/// the least wall-clock; a lopsided one (24/2/1) pays the wave's full width
/// for one child's runtime. Pure over step counts so the live wave results
/// and the durable `swarm_children` rows feed the same math.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaveParallelism {
    /// Children that reported a step count for the wave.
    pub width: usize,
    /// Σ child steps — the total work the wave performed.
    pub total_child_steps: u64,
    /// The slowest child's steps — the wave's critical child.
    pub critical_child_steps: u64,
    /// `total / (width × critical)` in basis points, capped at 10_000:
    /// 10_000 = perfectly balanced. `None` when there is nothing to balance
    /// (width < 2) or no measurable work (critical == 0).
    pub parallel_efficiency_bps: Option<u16>,
}

/// Compute one wave's balance from per-child step counts (one entry per
/// child, in any order). Children whose count is absent are excluded by the
/// caller — the wave-results constructor below passes every result's count;
/// the durable rollup passes only children with a persisted `steps` value.
pub fn wave_parallelism_from_step_counts(step_counts: &[u64]) -> WaveParallelism {
    let width = step_counts.len();
    let total_child_steps: u64 = step_counts.iter().copied().sum();
    let critical_child_steps = step_counts.iter().copied().max().unwrap_or(0);
    let parallel_efficiency_bps = match (width >= 2, critical_child_steps) {
        (true, critical) if critical > 0 => {
            Some(((total_child_steps * 10_000) / (width as u64 * critical)).min(10_000) as u16)
        }
        _ => None,
    };
    WaveParallelism {
        width,
        total_child_steps,
        critical_child_steps,
        parallel_efficiency_bps,
    }
}

/// One wave's balance from its child results (the wave-drain view: every
/// result carries its trajectory's step count, including zero-step degraded
/// failures).
pub fn wave_parallelism(results: &[GrubRunResult]) -> WaveParallelism {
    let step_counts: Vec<u64> = results
        .iter()
        .map(|result| result.steps.len() as u64)
        .collect();
    wave_parallelism_from_step_counts(&step_counts)
}

/// F-SWARM-08: run-level parallelism quality across all waves of a launch.
/// The critical path is PARL's `CriticalSteps` shape — the planner's own
/// iterations plus each wave's slowest child, the wall-clock step count of a
/// perfectly pipelined run. The run-level efficiency is the width-weighted
/// wave balance: `Σ total / Σ (width × critical)` in basis points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunParallelism {
    /// Waves with at least one counted child.
    pub wave_count: usize,
    /// Planner (main-agent) OxLoop iterations inside the launch window.
    pub planner_steps: u64,
    /// Σ every counted child's steps across all waves.
    pub total_child_steps: u64,
    /// `planner_steps` + Σ per-wave `critical_child_steps` — the run's
    /// serial-equivalent length along its longest chain.
    pub critical_path_steps: u64,
    /// Run-level balance in basis points, over the multi-child waves only
    /// (`Σ their steps / Σ (width × slowest)`). `None` when no wave had both
    /// ≥ 2 counted children and measurable work — a serial run (all width-1
    /// waves) has no parallel efficiency to report, which is itself the
    /// signal.
    pub parallel_efficiency_bps: Option<u16>,
}

/// Fold per-wave balance stats plus the planner's step count into the
/// run-level metric. Pure — the durable rollup and any test feed it the same
/// shapes.
pub fn run_parallelism(planner_steps: u64, waves: &[WaveParallelism]) -> RunParallelism {
    let counted: Vec<WaveParallelism> = waves
        .iter()
        .copied()
        .filter(|wave| wave.width > 0)
        .collect();
    let total_child_steps: u64 = counted.iter().map(|wave| wave.total_child_steps).sum();
    let critical_child_sum: u64 = counted.iter().map(|wave| wave.critical_child_steps).sum();
    // Efficiency is measured over the multi-child waves only: a width-1 wave
    // is neither numerator nor denominator (its steps ride the critical path,
    // not the efficiency), so a serial run reports `None`.
    let parallel_waves: Vec<&WaveParallelism> = counted
        .iter()
        .filter(|wave| wave.width >= 2 && wave.critical_child_steps > 0)
        .collect();
    let numerator: u64 = parallel_waves
        .iter()
        .map(|wave| wave.total_child_steps)
        .sum();
    let denominator: u64 = parallel_waves
        .iter()
        .map(|wave| wave.width as u64 * wave.critical_child_steps)
        .sum();
    let parallel_efficiency_bps =
        (denominator > 0).then(|| ((numerator * 10_000) / denominator).min(10_000) as u16);
    RunParallelism {
        wave_count: counted.len(),
        planner_steps,
        total_child_steps,
        critical_path_steps: planner_steps.saturating_add(critical_child_sum),
        parallel_efficiency_bps,
    }
}

/// Snapshot the dirty files of a worktree as workspace-relative paths. Used by
/// the orchestrator right before disposing the worktree so the Big Brain sees
/// what changed even after the dir is gone. Filtered with the same exclusion
/// predicate the artifact capture uses (build outputs + `.oxagent` harness
/// state) so the wave summary never advertises paths the capture refuses to
/// commit — the two lists must not drift.
///
/// Errors when the checkout is gone or unreadable: a child whose workspace
/// vanished mid-run did not do the work, and reporting it as "no changes"
/// makes five dead children look like five clean ones.
pub(crate) async fn changed_files_in(worktree: &Path) -> shared::error::Result<Vec<String>> {
    if !worktree.is_dir() {
        return Err(shared::error::Error::Tool(format!(
            "child workspace vanished mid-run: {}",
            worktree.display()
        )));
    }
    let files = git::dirty_files(worktree).await.map_err(|error| {
        shared::error::Error::Tool(format!(
            "cannot read child workspace {}: {}",
            worktree.display(),
            error
        ))
    })?;
    Ok(files
        .into_iter()
        .filter(|path| !git::is_capture_excluded_path(path))
        .collect())
}

/// Enrich a child session's flight receipt with the captured artifact data.
///
/// The receipt was already persisted by `persist_agent_run_audit` inside the
/// child's OxLoop. This second upsert layers the artifact fields onto it:
/// `changes_diff`, `base_revision`, `head_revision`, `changed_file_count`,
/// and a `metadata_json` stamp carrying `swarm_run_id`, `wave_index`,
/// `child_index`, `artifact_ref`, and `integration_state: "pending_review"`.
///
/// For `NoChanges` artifacts, only the status is stamped — no diff or ref.
pub(crate) async fn enrich_child_receipt(
    pool: &agent::AgentPool,
    child_session: &str,
    artifact: &git::WorktreeArtifact,
    run_ctx: &shared::swarm::SwarmRunContext,
    request: &crate::orchestrator::ChildRequest,
    exact_run_id: Option<&str>,
) -> shared::error::Result<()> {
    let Some(memory_arc) = pool.memory_handle() else {
        return Ok(()); // No agents — nothing to enrich.
    };
    let memory = memory_arc.as_ref();
    // Enrich the run that just finished: querying "newest run" by timestamp
    // can tie on coarse clocks. The receipt id is `oxloop:<run_id>`.
    let target_run_id = match exact_run_id {
        Some(id) => id.to_string(),
        None => {
            let runs = memory
                .list_agent_runs(&child_session.to_string(), 1, false)
                .await?;
            let Some(latest_run) = runs.first() else {
                return Ok(()); // No run to enrich — nothing to do.
            };
            latest_run.run_id.clone()
        }
    };
    let receipt_id = format!("oxloop:{target_run_id}");
    let mut found_receipt = None;
    for attempt in 0..20 {
        if let Some(receipt) = memory.get_flight_receipt(&receipt_id).await? {
            found_receipt = Some(receipt);
            break;
        }
        if attempt < 19 {
            // Terminal receipt persistence can land just after the trajectory.
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }
    let Some(mut receipt) = found_receipt else {
        return Ok(()); // Receipt still absent — nothing to stamp.
    };

    // Stamp the artifact fields.
    receipt.base_revision = Some(artifact.base_revision.clone());
    receipt.head_revision = Some(artifact.head_revision.clone());
    receipt.changed_file_count = artifact.changed_files.len();
    receipt.changes_diff = artifact.diff.clone();

    // Merge artifact metadata into the existing metadata_json. Preserve any
    // keys the runner already set.
    let mut metadata = receipt.metadata.as_object().cloned().unwrap_or_default();
    metadata.insert(
        "swarm_run_id".to_string(),
        serde_json::json!(run_ctx.swarm_run_id),
    );
    metadata.insert(
        "wave_index".to_string(),
        serde_json::json!(request.wave_index),
    );
    metadata.insert(
        "child_index".to_string(),
        serde_json::json!(request.child_index),
    );
    if artifact.status == git::ArtifactStatus::Captured {
        metadata.insert(
            "artifact_ref".to_string(),
            serde_json::json!(artifact.ref_name),
        );
        metadata.insert(
            "artifact_commit".to_string(),
            serde_json::json!(artifact.commit_sha),
        );
        metadata.insert(
            "integration_state".to_string(),
            serde_json::json!("pending_review"),
        );
    } else {
        metadata.insert(
            "integration_state".to_string(),
            serde_json::json!("no_changes"),
        );
    }
    metadata.insert(
        "diff_truncated".to_string(),
        serde_json::json!(artifact.diff_truncated),
    );
    receipt.metadata = serde_json::Value::Object(metadata);
    receipt.updated_at = chrono::Utc::now();

    memory.upsert_flight_receipt(receipt).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent::TrajectoryRecord;
    use shared::swarm::GrubRunStatus;

    fn blank_trajectory(status: &str) -> TrajectoryRecord {
        let mut t = TrajectoryRecord::new(
            "child-session".to_string(),
            "swarm-task",
            None,
            "do the thing",
            "test-model",
            None,
        );
        t.status = status.to_string();
        t.final_response = Some("done".to_string());
        t
    }

    /// A missing worktree must be distinguishable from a clean worktree.
    #[tokio::test]
    async fn changed_files_in_reports_a_vanished_workspace_instead_of_an_empty_list() {
        let root = std::env::temp_dir().join(format!("oxagent-vanished-{}", std::process::id()));
        let missing = root.join("swarm-gone").join("worktree");
        assert!(!missing.is_dir(), "precondition: the path is absent");

        let error = changed_files_in(&missing)
            .await
            .expect_err("a missing checkout must error, not report no changes");

        assert!(error.to_string().contains("vanished"), "{error}");
    }

    fn durable_step(
        iteration: usize,
        tool_calls: Vec<shared::types::ToolCall>,
        tool_results: Vec<shared::types::ToolResult>,
    ) -> memory::AgentRunStepRecord {
        memory::AgentRunStepRecord {
            iteration,
            llm_content: "…".to_string(),
            llm_reasoning: None,
            finish_reason: Some("tool_calls".to_string()),
            tool_calls,
            tool_results,
            started_at: chrono::Utc::now(),
            finished_at: None,
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            reasoning_tokens: None,
            reasoning_tokens_estimate: None,
            usage_source: String::new(),
            provider_attempts: None,
            stream_open_ms: None,
            first_token_ms: None,
            stream_decode_ms: None,
            reasoning_decode_ms: None,
            content_decode_ms: None,
        }
    }

    fn call(name: &str) -> shared::types::ToolCall {
        shared::types::ToolCall {
            id: format!("call-{name}"),
            name: name.to_string(),
            arguments: serde_json::json!({"command": "cargo"}),
        }
    }

    fn tool_failure(name: &str, error: Option<&str>) -> shared::types::ToolResult {
        shared::types::ToolResult {
            tool_name: name.to_string(),
            output: String::new(),
            error: error.map(str::to_string),
            data: None,
        }
    }

    /// A child stopped at its turn ceiling can still have a durable tool trail.
    #[test]
    fn a_failed_childs_durable_tail_rebuilds_its_last_calls() {
        let records: Vec<_> = (0..10)
            .map(|index| durable_step(index, vec![call("process_exec")], Vec::new()))
            .collect();

        let steps = steps_from_durable(&records, POSTMORTEM_STEP_WINDOW);

        assert_eq!(steps.len(), POSTMORTEM_STEP_WINDOW, "only the tail rides");
        assert_eq!(steps.first().map(|step| step.iteration), Some(4));
        assert_eq!(steps.last().map(|step| step.iteration), Some(9));
        assert_eq!(steps[0].tool_calls[0]["name"], "process_exec");
        assert_eq!(steps[0].llm_content, "", "bodies stay off the planner wire");
        assert!(steps[0].tool_results.is_empty());
    }

    #[test]
    fn the_last_tool_failure_is_the_newest_one_on_one_line() {
        let records = vec![
            durable_step(
                0,
                Vec::new(),
                vec![tool_failure("process_exec", Some("first"))],
            ),
            durable_step(1, Vec::new(), vec![tool_failure("process_exec", None)]),
            durable_step(
                2,
                Vec::new(),
                vec![tool_failure(
                    "process_exec",
                    Some("error[E0308]: mismatched types\n  --> src/render.rs:41:9"),
                )],
            ),
        ];

        assert_eq!(
            last_tool_failure(&records).as_deref(),
            Some("error[E0308]: mismatched types"),
            "the newest failure, first line only"
        );
        assert_eq!(
            last_tool_failure(&records[1..2]),
            None,
            "a child whose every call succeeded reports no tool failure"
        );
    }

    #[test]
    fn build_result_maps_status_and_echoes_request() {
        let trajectory = blank_trajectory("completed");
        let result = build_grub_run_result(&trajectory, "grug-fast", "do the thing", vec![], None);
        assert_eq!(result.status, GrubRunStatus::Completed);
        assert_eq!(result.specialist, "grug-fast");
        assert_eq!(result.task, "do the thing");
        assert_eq!(result.session_id, "child-session");
        assert_eq!(result.final_response.as_deref(), Some("done"));
    }

    #[test]
    fn build_result_carries_changed_files() {
        let trajectory = blank_trajectory("max_iterations");
        let result = build_grub_run_result(
            &trajectory,
            "grug",
            "task",
            vec!["src/lib.rs".to_string(), "tests/x.rs".to_string()],
            None,
        );
        assert_eq!(result.status, GrubRunStatus::MaxIterations);
        assert_eq!(
            result.changed_files,
            vec!["src/lib.rs".to_string(), "tests/x.rs".to_string()]
        );
    }

    #[test]
    fn failed_result_carries_error_and_survivable_text() {
        // A child that aborted on an unrecoverable error surfaces as a Failed
        // result with the error string and a short user-facing message, so the
        // Big Brain sees why the child died without the whole wave aborting.
        let error = shared::error::Error::Llm(
            "Failed to parse tool arguments: expected `,` or `}`".to_string(),
        );
        let result =
            build_failed_grub_run_result("child-1", "or_small_grug", "scrape wikipedia", &error);
        assert_eq!(result.status, GrubRunStatus::Failed);
        assert_eq!(result.session_id, "child-1");
        assert_eq!(result.specialist, "or_small_grug");
        assert_eq!(result.task, "scrape wikipedia");
        assert!(
            result
                .error
                .as_deref()
                .unwrap()
                .contains("Failed to parse tool arguments"),
            "error string must be preserved: {:?}",
            result.error
        );
        assert!(result
            .final_response
            .as_deref()
            .unwrap()
            .contains("Child run failed"));
        assert!(result.changed_files.is_empty());
        assert!(result.steps.is_empty());
        assert!(result.artifact.is_none());
    }

    // ---- F-SWARM-08: parallelism-quality metric ----

    /// A child result whose trajectory carries `steps` iterations.
    fn child_with_steps(steps: usize) -> GrubRunResult {
        let mut child = minimal_child();
        child.steps = (0..steps)
            .map(|iteration| TrajectoryStepSummary {
                iteration,
                llm_content: String::new(),
                finish_reason: None,
                tool_calls: Vec::new(),
                tool_results: Vec::new(),
                llm_reasoning: None,
                prompt_tokens: 0,
                completion_tokens: 0,
                total_tokens: 0,
            })
            .collect();
        child
    }

    fn minimal_child() -> GrubRunResult {
        GrubRunResult {
            session_id: "child".to_string(),
            specialist: "worker".to_string(),
            task: "t".to_string(),
            status: GrubRunStatus::Completed,
            final_response: None,
            final_reasoning: None,
            error: None,
            changed_files: Vec::new(),
            artifact: None,
            steps: Vec::new(),
            step_count: 0,
            prompt_tokens: 0,
            completion_tokens: 0,
            blocked: None,
            total_tokens: 0,
        }
    }

    #[test]
    fn synthetic_wave_critical_path_and_efficiency_numbers() {
        // F-SWARM-08 acceptance: critical-path and parallel-efficiency
        // numbers from a synthetic wave. A balanced 3-wide wave (10/10/10):
        // every child is the critical one at 10 steps, total 30, efficiency
        // perfect (30 / (3 × 10) = 10_000 bps).
        let balanced = wave_parallelism(&[
            child_with_steps(10),
            child_with_steps(10),
            child_with_steps(10),
        ]);
        assert_eq!(balanced.width, 3);
        assert_eq!(balanced.total_child_steps, 30);
        assert_eq!(balanced.critical_child_steps, 10);
        assert_eq!(balanced.parallel_efficiency_bps, Some(10_000));

        // The lopsided wave (24/2/1): the wave gates on the 24-step child, so
        // 27 steps of work ride a 3-wide wave — 27 / (3 × 24) = 3_750 bps.
        let lopsided = wave_parallelism(&[
            child_with_steps(24),
            child_with_steps(2),
            child_with_steps(1),
        ]);
        assert_eq!(lopsided.critical_child_steps, 24);
        assert_eq!(lopsided.total_child_steps, 27);
        assert_eq!(lopsided.parallel_efficiency_bps, Some(3_750));

        // A width-1 wave has nothing to balance; a workless wave neither.
        assert_eq!(
            wave_parallelism(&[child_with_steps(9)]).parallel_efficiency_bps,
            None
        );
        assert_eq!(
            wave_parallelism(&[child_with_steps(0), child_with_steps(0)]).parallel_efficiency_bps,
            None
        );
    }

    #[test]
    fn run_parallelism_folds_waves_into_the_parsl_critical_path() {
        // Two waves — balanced 3-wide (critical 10) then a 2-wide follow-up
        // (6/6, critical 6) — with a 12-step planner. Critical path = planner
        // + Σ per-wave slowest = 12 + 10 + 6 = 28. Run efficiency weights
        // each wave by its width × critical: (30 + 12) / (30 + 12) = 10_000.
        let waves = vec![
            wave_parallelism(&[
                child_with_steps(10),
                child_with_steps(10),
                child_with_steps(10),
            ]),
            wave_parallelism(&[child_with_steps(6), child_with_steps(6)]),
        ];
        let run = run_parallelism(12, &waves);
        assert_eq!(run.wave_count, 2);
        assert_eq!(run.planner_steps, 12);
        assert_eq!(run.total_child_steps, 42);
        assert_eq!(run.critical_path_steps, 28);
        assert_eq!(run.parallel_efficiency_bps, Some(10_000));

        // Mixed balance: the balanced wave plus the 24/2/1 wave —
        // total 57, denominator 30 + 72 = 102 → 5_588 bps; the critical
        // path still sums per-wave maxima (10 + 24).
        let mixed = vec![
            wave_parallelism(&[
                child_with_steps(10),
                child_with_steps(10),
                child_with_steps(10),
            ]),
            wave_parallelism(&[
                child_with_steps(24),
                child_with_steps(2),
                child_with_steps(1),
            ]),
        ];
        let run = run_parallelism(0, &mixed);
        assert_eq!(run.critical_path_steps, 34);
        assert_eq!(run.parallel_efficiency_bps, Some(5_588));

        // A serial run (every wave width-1) reports no efficiency — the
        // absence is the decomposition-quality signal.
        let serial = vec![
            wave_parallelism(&[child_with_steps(8)]),
            wave_parallelism(&[child_with_steps(9)]),
        ];
        let run = run_parallelism(4, &serial);
        assert_eq!(run.critical_path_steps, 4 + 8 + 9);
        assert_eq!(run.parallel_efficiency_bps, None);
    }

    #[test]
    fn parallelism_round_trips_through_the_rollup_json_shape() {
        // The metric rides `swarm_runs.result_json` inside the token rollup —
        // the persisted shape must round-trip.
        let waves = vec![wave_parallelism(&[
            child_with_steps(5),
            child_with_steps(5),
        ])];
        let run = run_parallelism(3, &waves);
        let json = serde_json::to_string(&run).unwrap();
        let back: RunParallelism = serde_json::from_str(&json).unwrap();
        assert_eq!(back, run);
        assert!(json.contains("\"critical_path_steps\":8"), "{json}");
        assert!(json.contains("\"parallel_efficiency_bps\":10000"), "{json}");
    }
}
