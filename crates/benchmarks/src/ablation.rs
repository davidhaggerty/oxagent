//! Paired delta statistics for ablation groups (B3): two arms, one
//! definition, cells paired by (target, task) — a lever's effect reported as
//! a mean delta with a paired bootstrap CI and a verdict-flip table.
//!
//! Pure over stored runs: no database, no network, no config. The pairing
//! refuses nothing itself — definition-version equality is the *service's*
//! check before it calls in; unpaired cells are disclosed, never silently
//! dropped from the counts.

use std::collections::HashMap;

use memory::{BenchmarkRun, BenchmarkTaskRun};

/// One cell measured under both arms (continuous cell score, 0.0..=1.0).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CellPair {
    pub target_agent: String,
    pub task_id: String,
    pub baseline_score: f64,
    pub arm_score: f64,
    pub delta: f64,
    pub baseline_passed: bool,
    pub arm_passed: bool,
}

/// The delta report for one (baseline, arm) pair of runs.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PairReport {
    /// Pairs in (target, task) order — deterministic across reloads.
    pub pairs: Vec<CellPair>,
    pub paired_cells: usize,
    /// Cells present on one side only (name says which side). Disclosed, not
    /// imputed: a delta over the paired intersection is all the stats claim.
    pub unpaired_baseline: usize,
    pub unpaired_arm: usize,
    pub baseline_passes: usize,
    pub arm_passes: usize,
    pub mean_delta: f64,
    /// Paired bootstrap 95% CI (B=2000, fixed-seed xorshift — descriptive).
    pub ci_low: f64,
    pub ci_high: f64,
    /// Verdict flips: gained = baseline failed -> arm passed; lost = the
    /// reverse. The verdict alone doesn't say *direction* — flips do.
    pub gained: usize,
    pub lost: usize,
    /// Serialized verdict so `--json` consumers see exactly what the prose
    /// prints: the CI excludes zero AND at least 2 pairs back it. A single
    /// pair's point estimate is not an interval and must never claim a
    /// detectable effect.
    pub excludes_zero: bool,
}

/// Pair two runs' cells by (target, task) and compute the delta report.
/// Runs that did not execute the same definition are refused *before* this
/// is called (the service's version check).
pub fn pair_cells(baseline: &BenchmarkRun, arm: &BenchmarkRun) -> PairReport {
    let arm_index: HashMap<(&str, &str), &BenchmarkTaskRun> = arm
        .task_runs
        .iter()
        .map(|cell| ((cell.target_agent.as_str(), cell.task_id.as_str()), cell))
        .collect();
    let mut matched_arm: std::collections::HashSet<(String, String)> =
        std::collections::HashSet::new();
    let mut pairs: Vec<CellPair> = Vec::new();
    for cell in &baseline.task_runs {
        let key = (cell.target_agent.as_str(), cell.task_id.as_str());
        if let Some(arm_cell) = arm_index.get(&key) {
            matched_arm.insert((cell.target_agent.clone(), cell.task_id.clone()));
            pairs.push(CellPair {
                target_agent: cell.target_agent.clone(),
                task_id: cell.task_id.clone(),
                baseline_score: cell.score,
                arm_score: arm_cell.score,
                delta: arm_cell.score - cell.score,
                baseline_passed: cell.passed,
                arm_passed: arm_cell.passed,
            });
        }
    }
    pairs.sort_by(|a, b| {
        a.target_agent
            .cmp(&b.target_agent)
            .then_with(|| a.task_id.cmp(&b.task_id))
    });
    let unpaired_baseline = baseline.task_runs.len() - pairs.len();
    let unpaired_arm = arm
        .task_runs
        .iter()
        .filter(|cell| !matched_arm.contains(&(cell.target_agent.clone(), cell.task_id.clone())))
        .count();
    let (mean_delta, ci_low, ci_high) = paired_bootstrap_ci(&pairs);
    let gained = pairs
        .iter()
        .filter(|p| !p.baseline_passed && p.arm_passed)
        .count();
    let lost = pairs
        .iter()
        .filter(|p| p.baseline_passed && !p.arm_passed)
        .count();
    let excludes_zero = pairs.len() >= 2 && (ci_low > 0.0 || ci_high < 0.0);
    PairReport {
        paired_cells: pairs.len(),
        unpaired_baseline,
        unpaired_arm,
        baseline_passes: pairs.iter().filter(|p| p.baseline_passed).count(),
        arm_passes: pairs.iter().filter(|p| p.arm_passed).count(),
        pairs,
        mean_delta,
        ci_low,
        ci_high,
        gained,
        lost,
        excludes_zero,
    }
}

/// Paired bootstrap: resample *pairs* (never cells independently — the same
/// cell measured twice is one observation), B=2000, fixed-seed xorshift for
/// reproducibility (the same descriptive-CI scheme as `bootstrap_score_ci`).
/// Fewer than 2 pairs: CI degenerates to the point estimate.
fn paired_bootstrap_ci(pairs: &[CellPair]) -> (f64, f64, f64) {
    if pairs.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    let n = pairs.len();
    let mean = pairs.iter().map(|p| p.delta).sum::<f64>() / n as f64;
    if n < 2 {
        return (mean, mean, mean);
    }
    let mut state: u64 = 0x2545_F491_4F6C_DD1D;
    let mut next_rand = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let b = 2000usize;
    let mut resampled: Vec<f64> = Vec::with_capacity(b);
    for _ in 0..b {
        let mut total = 0.0f64;
        for _ in 0..n {
            let idx = (next_rand() % n as u64) as usize;
            total += pairs[idx].delta;
        }
        resampled.push(total / n as f64);
    }
    resampled.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let pick = |p: f64| resampled[((p * (b - 1) as f64).round() as usize).min(b - 1)];
    (mean, pick(0.025), pick(0.975))
}

/// Everything `ablation-result` prints or JSON-dumps: the pairing plus the
/// run identities that produced it.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AblationOutcome {
    pub group_id: String,
    pub baseline_arm: String,
    pub arm_name: String,
    pub baseline_run_id: String,
    pub arm_run_id: String,
    /// The definition version BOTH arms executed (checked equal by the
    /// service; `None` only when neither stamped one — refused there too).
    pub definition_version: Option<i64>,
    pub report: PairReport,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(target: &str, task: &str, score: f64, passed: bool) -> BenchmarkTaskRun {
        BenchmarkTaskRun {
            task_run_id: format!("{target}:{task}"),
            run_id: "r".to_string(),
            task_id: task.to_string(),
            target_agent: target.to_string(),
            requested_agent: Some(target.to_string()),
            selected_agent: None,
            model: None,
            provider_type: None,
            receipt_id: None,
            status: if passed { "passed" } else { "failed" }.to_string(),
            score,
            passed,
            duration_ms: None,
            tool_call_count: 0,
            disallowed_tool_attempt_count: 0,
            verification_count: 0,
            verification_failed_count: 0,
            changed_file_count: 0,
            failure_reason: None,
            failure_category: None,
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 0,
            estimated_cost_usd: None,
            pricing_revision: None,
            scoring_details: serde_json::json!({}),
            review_state: None,
            review_note: None,
            reviewed_at: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    fn run_with(cells: Vec<BenchmarkTaskRun>) -> BenchmarkRun {
        let mut run = crate::new_run("bench", vec!["auto".to_string()]);
        run.task_runs = cells;
        run
    }

    #[test]
    fn identical_arms_delta_to_zero_with_a_degenerate_ci() {
        let cells = vec![
            cell("auto", "t1", 1.0, true),
            cell("auto", "t2", 0.0, false),
        ];
        let report = pair_cells(&run_with(cells.clone()), &run_with(cells));
        assert_eq!(report.paired_cells, 2);
        assert!((report.mean_delta - 0.0).abs() < 1e-12);
        assert!((report.ci_low - 0.0).abs() < 1e-12);
        assert!((report.ci_high - 0.0).abs() < 1e-12);
        assert!(!report.excludes_zero);
        assert_eq!(report.gained, 0);
        assert_eq!(report.lost, 0);
        assert_eq!(report.unpaired_baseline, 0);
        assert_eq!(report.unpaired_arm, 0);
    }

    #[test]
    fn constant_gain_reports_full_gain_ci_and_flips() {
        let baseline = vec![
            cell("auto", "t1", 0.0, false),
            cell("auto", "t2", 0.0, false),
        ];
        let arm = vec![cell("auto", "t1", 1.0, true), cell("auto", "t2", 1.0, true)];
        let report = pair_cells(&run_with(baseline), &run_with(arm));
        assert!((report.mean_delta - 1.0).abs() < 1e-12);
        assert!(
            (report.ci_low - 1.0).abs() < 1e-12,
            "ci_low {}",
            report.ci_low
        );
        assert!(report.excludes_zero);
        assert_eq!(report.gained, 2);
        assert_eq!(report.lost, 0);
        assert_eq!(report.baseline_passes, 0);
        assert_eq!(report.arm_passes, 2);
    }

    #[test]
    fn single_pair_never_claims_a_detectable_effect() {
        // One pair's CI degenerates to its point estimate — a nonzero delta
        // would produce ci_low == ci_high == delta and read as "the lever
        // moved the metric at 95%". The verdict is gated on the pair count.
        let baseline = vec![cell("auto", "t1", 0.0, false)];
        let arm = vec![cell("auto", "t1", 1.0, true)];
        let report = pair_cells(&run_with(baseline), &run_with(arm));
        assert_eq!(report.paired_cells, 1);
        assert!((report.mean_delta - 1.0).abs() < 1e-12);
        assert!(!report.excludes_zero);
    }

    #[test]
    fn verdict_is_serialized_for_json_consumers() {
        // `ablation-result` renders its headline verdict from the
        // serialized report; a method would never reach the wire and every
        // run would print "no detectable effect".
        let baseline = vec![
            cell("auto", "t1", 0.0, false),
            cell("auto", "t2", 0.0, false),
        ];
        let arm = vec![cell("auto", "t1", 1.0, true), cell("auto", "t2", 1.0, true)];
        let json = serde_json::to_value(pair_cells(&run_with(baseline), &run_with(arm))).unwrap();
        assert_eq!(json["excludes_zero"], true);
    }

    #[test]
    fn unpaired_cells_are_disclosed_not_imputed() {
        let baseline = vec![
            cell("auto", "t1", 1.0, true),
            cell("auto", "t-only-base", 1.0, true),
        ];
        let arm = vec![
            cell("auto", "t1", 1.0, true),
            cell("auto", "t-only-arm", 1.0, true),
        ];
        let report = pair_cells(&run_with(baseline), &run_with(arm));
        assert_eq!(report.paired_cells, 1);
        assert_eq!(report.unpaired_baseline, 1);
        assert_eq!(report.unpaired_arm, 1);
        assert!((report.mean_delta).abs() < 1e-12);
    }

    #[test]
    fn mixed_flips_count_both_directions() {
        let baseline = vec![
            cell("auto", "t1", 0.0, false),
            cell("auto", "t2", 1.0, true),
        ];
        let arm = vec![
            cell("auto", "t1", 1.0, true),
            cell("auto", "t2", 0.0, false),
        ];
        let report = pair_cells(&run_with(baseline), &run_with(arm));
        assert_eq!(report.gained, 1);
        assert_eq!(report.lost, 1);
        assert!((report.mean_delta).abs() < 1e-12);
    }
}
