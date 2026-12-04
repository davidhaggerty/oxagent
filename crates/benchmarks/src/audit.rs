//! Receipt re-scoring audit.
//!
//! Re-scores stored flight receipts against the *current* benchmark
//! definitions and compares each cell's verdict with the one recorded at run
//! time. A flip means the recorded verdict no longer matches the current
//! scoring rule — either the definition changed since the run (expected, for
//! version bumps) or the current rule grades that cell wrong (a live false
//! positive/negative). This is the calibration loop's discovery machinery:
//! cycles 2–5's fixes were all found by exactly this re-score.
//!
//! Granularity contract: `recorded_pass` is the **cell** verdict (the
//! majority vote across samples), while `current_pass` re-scores **one
//! receipt** (one sample). For single-sample cells the two are the same
//! granularity and a flip is a true verdict reversal. For multi-sample cells
//! a flip means "this receipt would grade differently" — it does *not*
//! reverse the cell's recorded majority verdict. `samples_total` /
//! `cell_score` carry the cell context so consumers can tell the cases apart.

use memory::{BenchmarkTask, BenchmarkTaskRun, FlightReceipt};
use shared::verification::VerificationResult;

/// One audited cell: the recorded verdict vs the current-rule verdict.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CellAudit {
    pub task_id: String,
    pub receipt_id: String,
    /// The verdict recorded at run time — the **cell** verdict (majority
    /// vote across samples when `samples_total > 1`).
    pub recorded_pass: bool,
    /// The verdict under the current definition's scoring rule — the
    /// **receipt** verdict (one sample of the cell).
    pub current_pass: bool,
    /// Why the cell failed under the current rule (None when it passes).
    pub current_failure_reason: Option<String>,
    /// Set when the cell could not be re-scored (task no longer exists in the
    /// definition, or the receipt has no response text to score).
    pub skipped: bool,
    /// How many samples the cell ran with (1 = receipt and cell are the same
    /// granularity). Defaults to 1 when the run recorded no sample count.
    #[serde(default)]
    pub samples_total: usize,
    /// The cell's recorded score (sample pass ratio, 0.0–1.0) — the context
    /// behind the recorded majority verdict.
    #[serde(default)]
    pub cell_score: f64,
}

impl CellAudit {
    /// Whether the recorded verdict disagrees with the current rule.
    pub fn is_flip(&self) -> bool {
        !self.skipped && self.recorded_pass != self.current_pass
    }
}

/// Re-score one stored cell against a task's current scoring rule.
///
/// The receipt's own verification rows feed the verification-based rules
/// (`requires_verification` / `expected_output`), so execution-graded tasks
/// are audited with the evidence that was captured at run time.
pub fn audit_receipt(
    run_id: &str,
    task: &BenchmarkTask,
    task_run: &BenchmarkTaskRun,
    receipt: &FlightReceipt,
) -> CellAudit {
    if receipt
        .final_response
        .as_deref()
        .is_none_or(|s| s.is_empty())
    {
        return CellAudit {
            task_id: task_run.task_id.clone(),
            receipt_id: receipt.receipt_id.clone(),
            recorded_pass: task_run.passed,
            current_pass: task_run.passed,
            current_failure_reason: None,
            skipped: true,
            samples_total: task_run
                .scoring_details
                .pointer("/samples/count")
                .and_then(serde_json::Value::as_u64)
                .map(|n| n.max(1) as usize)
                .unwrap_or(1),
            cell_score: task_run.score,
        };
    };
    let verification_results: Vec<VerificationResult> = receipt
        .verifications
        .iter()
        .map(|v| VerificationResult {
            command: v.command.clone(),
            success: v.success,
            exit_code: v.exit_code,
            output: v.output.clone(),
            executed_at: v.executed_at,
        })
        .collect();
    let rescored = crate::score_receipt(
        run_id,
        task,
        &task_run.target_agent,
        task_run.selected_agent.clone(),
        Some(receipt),
        None,
        None,
        &verification_results,
    );
    CellAudit {
        task_id: task_run.task_id.clone(),
        receipt_id: receipt.receipt_id.clone(),
        recorded_pass: task_run.passed,
        current_pass: rescored.passed,
        current_failure_reason: if rescored.passed {
            None
        } else {
            rescored.failure_reason
        },
        skipped: false,
        samples_total: task_run
            .scoring_details
            .pointer("/samples/count")
            .and_then(serde_json::Value::as_u64)
            .map(|n| n.max(1) as usize)
            .unwrap_or(1),
        cell_score: task_run.score,
    }
}
