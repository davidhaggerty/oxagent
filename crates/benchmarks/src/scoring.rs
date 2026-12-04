//! Scoring and scorecards — response/receipt scoring, the task scoring
//! engine, bootstrap confidence intervals, run finalization and progress,
//! scorecard rendering, and run construction.

use chrono::Utc;
use memory::{
    BenchmarkDefinition, BenchmarkRun, BenchmarkScorecard, BenchmarkTask, BenchmarkTaskRun,
    FlightReceipt, FAILURE_CATEGORY_ERROR, FAILURE_CATEGORY_MISMATCH, FAILURE_CATEGORY_TIMEOUT,
    REVIEW_STATE_FAIL, REVIEW_STATE_PASS, REVIEW_STATE_PENDING,
};
use serde_json::json;
use shared::VerificationResult;
use uuid::Uuid;

use crate::HUMAN_REVIEW_RULE;

/// Read one scoring rule by name, checking the id against the published
/// catalog (`SCORING_RULES` — the authoring validator's accepted set and
/// the authoring payload's advertised presets). A rule the scorer honors
/// but the catalog omits is a rule no task can declare (the validator
/// rejects it) and no authoring model is ever told about it. The check is
/// a debug assertion, so a debug build (every test run) fails on such a
/// hole.
fn rule_value<'a>(rules: &'a serde_json::Value, id: &str) -> Option<&'a serde_json::Value> {
    debug_assert!(
        crate::SCORING_RULES.iter().any(|rule| rule.id == id),
        "the scorer honors scoring rule '{id}', which the published catalog omits"
    );
    rules.get(id)
}

/// The error excerpt of a failed call to `tool_name`, when the receipt has
/// one, and the cause of that failure: a construct gate that fails on a
/// *failed* call must say so, so the operator can tell "the model never
/// tried" from "the try was refused" — and who refused it.
fn failed_call_cause(
    receipt: Option<&FlightReceipt>,
    tool_name: &str,
) -> Option<(&'static str, String)> {
    let call = receipt?
        .tool_calls
        .iter()
        .find(|call| call.tool_name == tool_name && call.success == Some(false))?;
    let cause = crate::tool_failure::classify(call.result_text.as_deref());
    let text = call.result_text.as_deref().unwrap_or("").trim();
    if text.is_empty() {
        Some((cause, "the call reported an error".to_string()))
    } else {
        Some((cause, text.chars().take(120).collect()))
    }
}

/// The tools the delegation stamp is written for: a successful
/// `grug_agent`/`swarm_spawn` call is a delegation (the agent's own
/// predicate), so a refused call to one of them is a refused delegation.
const DELEGATION_TOOLS: [&str; 2] = ["grug_agent", "swarm_spawn"];

/// True when the cell's failure was a construct the environment refused:
/// every rule that failed is a construct gate, and the gated call was
/// refused by the platform or the machine. The model did the work and the
/// harness turned the construct away, so the cell measured the harness —
/// charging it to the model would rank a model against a broken sandbox.
fn construct_refused_by_environment(
    receipt: Option<&FlightReceipt>,
    task: &BenchmarkTask,
    failed_rules: &[RuleVerdict],
) -> bool {
    if failed_rules.is_empty() {
        return false;
    }
    // The gates whose failure can be a refusal, and the tool each one
    // requires: `expected_tools` names its tools, `requires_subagent` is
    // the delegation stamp.
    let mut gated: Vec<String> = Vec::new();
    let mut construct_only = true;
    for verdict in failed_rules {
        match verdict.rule {
            "expected_tools" => {
                if let Some(expected) = task
                    .scoring_rules
                    .get("expected_tools")
                    .and_then(|value| value.as_array())
                {
                    gated.extend(
                        expected
                            .iter()
                            .filter_map(|value| value.as_str())
                            .map(str::to_string),
                    );
                }
            }
            "requires_subagent" => {
                gated.extend(DELEGATION_TOOLS.iter().map(|tool| tool.to_string()));
            }
            _ => construct_only = false,
        }
    }
    if !construct_only || gated.is_empty() {
        return false;
    }
    receipt
        .map(|receipt| {
            receipt.tool_calls.iter().any(|call| {
                call.success == Some(false)
                    && gated.iter().any(|tool| tool == &call.tool_name)
                    && crate::tool_failure::classify(call.result_text.as_deref())
                        == crate::tool_failure::CAUSE_ENVIRONMENT_REFUSAL
            })
        })
        .unwrap_or(false)
}

/// One failed scoring rule, named. `detail` is the same sentence the cell's
/// `failure_reason` carries, so the structured verdict and the free-text
/// reason can never disagree: a consumer reads the rule name, a human reads
/// the sentence.
#[derive(Debug, Clone)]
struct RuleVerdict {
    rule: &'static str,
    detail: String,
}

/// Record a failed rule and its reason in one step: the free-text
/// `failure_reason` and the structured `failed_rules` list are written
/// together, so a rule that failed can never be missing from one of them.
fn fail_rule(
    verdicts: &mut Vec<RuleVerdict>,
    reasons: &mut Vec<String>,
    rule: &'static str,
    detail: String,
) {
    verdicts.push(RuleVerdict {
        rule,
        detail: detail.clone(),
    });
    reasons.push(detail);
}

/// The scoring rules that say the answer did not say what the task wanted:
/// the content rules. A cell that fails one of these is a MISMATCH — the
/// model answered, and the answer was wrong or missing — and the report
/// names those cells with their reasons.
pub(crate) const CONTENT_MISMATCH_RULES: &[&str] = &[
    "expected_contains",
    "expected_contains_all",
    "expected_contains_any",
    "expected_values",
    "expected_output",
    "expected_tool_line",
];

/// The tail of what the model answered, collapsed and bounded: when a cell
/// mismatches, "response missing 'X'" says what was wanted, and the answer
/// that came back is the other half of the story (a model that counted every
/// shard correctly and then mis-summed its own table answers "35" where the
/// task wanted "37"). The tail is the informative end — the answer line is
/// usually last.
fn answer_tail(response_text: Option<&str>) -> String {
    let Some(text) = response_text else {
        return String::new();
    };
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return String::new();
    }
    const MAX: usize = 120;
    let count = collapsed.chars().count();
    if count <= MAX {
        return collapsed;
    }
    let tail: String = collapsed.chars().skip(count - MAX).collect();
    format!("…{tail}")
}

/// The note that carries the answer back with the mismatch: what the task
/// wanted, and what came instead.
fn answer_note(response_text: Option<&str>) -> String {
    let tail = answer_tail(response_text);
    if tail.is_empty() {
        return String::new();
    }
    format!(" (the answer ended with: {tail})")
}

/// Who a cell's outcome is attributable to.
///
/// `model` — the model answered and the task's rules decided the cell.
/// `harness` — the cell could not be executed (an unresolvable fixture, a
/// provider outage, a missing external harness): no model verdict exists, so
/// the failure is the harness's.
/// `timeout` — the cell ran past its deadline: no final verdict exists.
/// `unknown` — a row written before the origin was recorded. Its attribution
/// is not recoverable, and the instrument says so instead of guessing.
pub const ORIGIN_MODEL: &str = "model";
pub const ORIGIN_HARNESS: &str = "harness";
pub const ORIGIN_TIMEOUT: &str = "timeout";
pub const ORIGIN_UNKNOWN: &str = "unknown";

/// The recorded attribution of a task run's outcome, read from the cell's
/// scoring details. A row written before the origin was recorded reads as
/// `unknown`: the instrument never guesses an attribution it did not observe.
pub fn failure_origin_of(task_run: &BenchmarkTaskRun) -> &str {
    match task_run
        .scoring_details
        .get("failure_origin")
        .and_then(|value| value.as_str())
    {
        Some(origin @ (ORIGIN_MODEL | ORIGIN_HARNESS | ORIGIN_TIMEOUT)) => origin,
        _ => ORIGIN_UNKNOWN,
    }
}

/// The attribution of a cell's outcome, derived from the cell's own verdict.
///
/// A cell that failed on a `timeout` ran out of time. A cell that failed on
/// an `error` never produced a model verdict — an unresolvable fixture, a
/// provider outage, a missing external harness — so the failure is the
/// harness's. A cell that failed on a `mismatch` was graded against an
/// answer, so the model's. `execution_failed` says the cell produced no
/// answer at all, which makes an otherwise-mislabeled failure the harness's.
pub fn origin_for(
    execution_failed: bool,
    passed: bool,
    failure_category: Option<&str>,
) -> &'static str {
    if passed {
        return ORIGIN_MODEL;
    }
    match failure_category {
        Some(FAILURE_CATEGORY_TIMEOUT) => ORIGIN_TIMEOUT,
        Some(FAILURE_CATEGORY_ERROR) => ORIGIN_HARNESS,
        _ if execution_failed => ORIGIN_HARNESS,
        _ => ORIGIN_MODEL,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn score_receipt(
    run_id: &str,
    task: &BenchmarkTask,
    target_agent: &str,
    selected_agent: Option<String>,
    receipt: Option<&FlightReceipt>,
    error: Option<String>,
    failure_category: Option<&str>,
    verification_results: &[VerificationResult],
) -> BenchmarkTaskRun {
    score_task(
        run_id,
        task,
        target_agent,
        selected_agent,
        receipt,
        None,
        error,
        failure_category,
        verification_results,
    )
}

pub fn score_response(
    run_id: &str,
    task: &BenchmarkTask,
    target_agent: &str,
    selected_agent: Option<String>,
    receipt: Option<&FlightReceipt>,
    response: &str,
    verification_results: &[VerificationResult],
) -> BenchmarkTaskRun {
    score_task(
        run_id,
        task,
        target_agent,
        selected_agent,
        receipt,
        Some(response),
        None,
        None,
        verification_results,
    )
}

/// Extract every `LABEL=<number>` value from a response (e.g. `P3=50.7`).
/// The label must sit at a word boundary (so `P3` never matches inside `SP3`
/// or `P30`); whitespace around the `=` is tolerated (`P3 = 50.7` is the same
/// value — F19: strict adjacency silently failed correct answers that spaced
/// the sign), and the number may carry a sign, decimals, and a trailing `%`.
pub(crate) fn labeled_values_in_text(text: &str, label: &str) -> Vec<f64> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(pos) = rest.find(label) {
        let before = &rest[..pos];
        let boundary_ok = before
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        let after = rest[pos + label.len()..].trim_start();
        if boundary_ok && after.starts_with('=') {
            let number = after[1..].trim_start();
            let end = number
                .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
                .unwrap_or(number.len());
            let end = if end > 0 && number.as_bytes()[end - 1] == b'.' {
                end - 1
            } else {
                end
            };
            if let Ok(value) = number[..end].parse::<f64>() {
                out.push(value);
            }
        }
        rest = after;
    }
    out
}

/// Whether `actual` matches `expected` within a relative tolerance, optionally
/// treating percent-scaled forms as equivalent (50.7 ≡ 0.507, and vice versa).
/// Relative error uses the expected value as the reference, so a 1% tolerance
/// on 19.93 accepts 19.9 (0.15% off) and 20 (0.35% off) but rejects 19
/// (4.7% off).
pub(crate) fn value_matches(
    actual: f64,
    expected: f64,
    tolerance: f64,
    percent_equivalent: bool,
) -> bool {
    if (actual - expected).abs() <= tolerance * expected.abs() {
        return true;
    }
    if percent_equivalent {
        if (actual / 100.0 - expected).abs() <= tolerance * expected.abs() {
            return true;
        }
        if (actual * 100.0 - expected).abs() <= tolerance * expected.abs() {
            return true;
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn score_task(
    run_id: &str,
    task: &BenchmarkTask,
    target_agent: &str,
    selected_agent: Option<String>,
    receipt: Option<&FlightReceipt>,
    response: Option<&str>,
    error: Option<String>,
    failure_category: Option<&str>,
    verification_results: &[VerificationResult],
) -> BenchmarkTaskRun {
    let now = Utc::now();
    let used_tools = receipt
        .map(|receipt| {
            receipt
                .tool_calls
                .iter()
                .map(|tool| tool.tool_name.clone())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    // The calls that actually worked. A construct gate asks whether the
    // model DID the thing; a call that errored is an attempt, not a
    // delegation. The receipt records each call's own error status, so the
    // instrument can tell the two apart instead of counting the intent.
    let successful_tools = receipt
        .map(|receipt| {
            receipt
                .tool_calls
                .iter()
                .filter(|call| call.success == Some(true))
                .map(|call| call.tool_name.clone())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    // The failed calls and what caused them. A failed call is not one
    // thing: the model's arguments can be wrong, the platform can refuse
    // the call, or the call can run and the work fail. The cause decides
    // who owns the cell, so the cell records it beside the calls.
    let tool_failures = receipt
        .map(crate::tool_failure::summarize)
        .unwrap_or_default();
    let allowed = &task.allowed_tools;
    let disallowed = used_tools
        .iter()
        .filter(|tool| !allowed.iter().any(|allowed| allowed == *tool))
        .count() as i64;
    let execution_failed = error.is_some();
    let mut passed = !execution_failed && disallowed == 0;
    let mut reasons = Vec::new();
    // The rules that failed, named: "which rule decided this cell" must be a
    // fact a query can read, not a sentence a human has to parse.
    let mut rule_verdicts: Vec<RuleVerdict> = Vec::new();
    if let Some(error) = error {
        passed = false;
        fail_rule(&mut rule_verdicts, &mut reasons, "execution_error", error);
    }
    if disallowed > 0 {
        fail_rule(
            &mut rule_verdicts,
            &mut reasons,
            "allowed_tools",
            format!("{disallowed} disallowed tool attempt(s)"),
        );
    }

    apply_tool_rules(
        task,
        receipt,
        &used_tools,
        &successful_tools,
        &mut passed,
        &mut rule_verdicts,
        &mut reasons,
    );

    apply_delegation_rules(task, receipt, &mut passed, &mut rule_verdicts, &mut reasons);

    apply_receipt_budget_rule(task, receipt, &mut passed, &mut rule_verdicts, &mut reasons);

    // Substring rules match against the response with markdown bold markers
    // (`**`) stripped. Models frequently bold their answer lines, and a
    // bolded label ("**EV_ORIGINAL:** 0") carries the same value as a plain
    // one — the real cohort produced exactly such a false negative
    // (asymmetric_game receipt 3178c225: correct EVs failed purely on the
    // `**` between the colon and the value). Only formatting is removed;
    // values are untouched, so no match is created that was not the model's
    // own answer.
    let response_text = response
        .or_else(|| receipt.and_then(|receipt| receipt.final_response.as_deref()))
        .map(|text| text.replace("**", ""));

    apply_response_rules(
        task,
        receipt,
        response_text.as_deref(),
        &mut passed,
        &mut rule_verdicts,
        &mut reasons,
    );
    apply_verification_rules(
        task,
        receipt,
        verification_results,
        execution_failed,
        &mut passed,
        &mut rule_verdicts,
        &mut reasons,
    );
    let changed_paths = receipt
        .map(|receipt| {
            receipt
                .files
                .iter()
                .map(|file| file.path.trim_start_matches("./").to_string())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    apply_changed_path_rules(
        task,
        &changed_paths,
        &mut passed,
        &mut rule_verdicts,
        &mut reasons,
    );

    // A cell the harness could not execute has no model verdict to grade.
    // The rules above would attach phantom content verdicts to a model that
    // never ran ("response missing 'HX-941DBA5B3B33'", "tool 'swarm_spawn'
    // was never called"), so the harness error stands alone: the cell's
    // failure is the harness's, and the model was never asked.
    if execution_failed {
        reasons.truncate(1);
        rule_verdicts.truncate(1);
    }
    let receipt_id = receipt.map(|receipt| receipt.receipt_id.clone());
    // A human-review cell has no machine verdict: it runs, persists its
    // transcript + artifacts + receipt, then finalizes with `review_state =
    // pending` and stays out of the run's pass-rate until an operator records a
    // verdict. An execution error is different — no artifact exists, so there is
    // nothing for a person to look at and it stays a machine failure.
    let awaiting_review = rule_value(&task.scoring_rules, HUMAN_REVIEW_RULE)
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
        && !execution_failed;
    if awaiting_review {
        passed = false;
    }
    // Resolve the typed failure category. An explicit category (timeout/error
    // reported by the runner) takes precedence; otherwise a failing task is a
    // scoring mismatch by default. A pending review is not a failure.
    let failure_category: Option<String> = if passed || awaiting_review {
        None
    } else {
        let normalized = match failure_category {
            Some(FAILURE_CATEGORY_TIMEOUT) => Some(FAILURE_CATEGORY_TIMEOUT),
            Some(FAILURE_CATEGORY_ERROR) => Some(FAILURE_CATEGORY_ERROR),
            Some(FAILURE_CATEGORY_MISMATCH) => Some(FAILURE_CATEGORY_MISMATCH),
            _ => Some(FAILURE_CATEGORY_MISMATCH),
        };
        normalized.map(str::to_string)
    };
    // Who the cell's outcome belongs to. A cell the harness could not execute
    // produced no model verdict, so its failure is the harness's; a cell that
    // ran out of time produced no final verdict either. The origin is what
    // makes a suite's 0% readable — "the model cannot do this" and "the
    // harness never ran it" are different measurements, and only one of them
    // says anything about the model.
    // A construct the environment refused is the harness's too: the model
    // did the work and the harness turned the construct away, so the cell
    // measured the harness, not the model. The environment is blamed only
    // when the text says so — every other cause stays the model's.
    let failure_origin = if !passed
        && !execution_failed
        && construct_refused_by_environment(receipt, task, &rule_verdicts)
    {
        ORIGIN_HARNESS
    } else {
        origin_for(execution_failed, passed, failure_category.as_deref())
    };
    BenchmarkTaskRun {
        task_run_id: format!("{}:{}:{}", run_id, target_agent, task.name),
        run_id: run_id.to_string(),
        task_id: task.task_id.clone(),
        target_agent: target_agent.to_string(),
        requested_agent: Some(target_agent.to_string()),
        selected_agent: receipt
            .and_then(|receipt| receipt.selected_agent.clone())
            .or(selected_agent),
        model: receipt.and_then(|receipt| receipt.model.clone()),
        provider_type: None,
        receipt_id,
        status: if awaiting_review {
            // `completed` is the execution lifecycle's word for "ran to the
            // end"; the verdict lives in review_state, so a pending cell never
            // masquerades as passed or failed.
            "completed"
        } else if passed {
            "passed"
        } else {
            "failed"
        }
        .to_string(),
        score: if passed { 1.0 } else { 0.0 },
        passed,
        review_state: awaiting_review.then(|| REVIEW_STATE_PENDING.to_string()),
        review_note: None,
        reviewed_at: None,
        duration_ms: receipt.and_then(|receipt| receipt.duration_ms),
        // Pier receipts carry no per-call events — the harness envelope
        // reports the total instead; prefer it when the event list is empty
        // (an in-process cell with zero calls has an empty total too, so the
        // two paths agree).
        tool_call_count: receipt
            .map(|receipt| {
                if receipt.tool_calls.is_empty() {
                    receipt.total_tool_calls as i64
                } else {
                    used_tools.len() as i64
                }
            })
            .unwrap_or(used_tools.len() as i64),
        disallowed_tool_attempt_count: disallowed,
        verification_count: receipt
            .map(|receipt| receipt.verification_count as i64)
            .unwrap_or(0)
            + verification_results.len() as i64,
        verification_failed_count: receipt
            .map(|receipt| receipt.verification_failed_count as i64)
            .unwrap_or(0)
            + verification_results.iter().filter(|r| !r.success).count() as i64,
        changed_file_count: receipt
            .map(|receipt| receipt.changed_file_count as i64)
            .unwrap_or(0),
        prompt_tokens: receipt.map(|receipt| receipt.prompt_tokens).unwrap_or(0),
        completion_tokens: receipt
            .map(|receipt| receipt.completion_tokens)
            .unwrap_or(0),
        total_tokens: receipt.map(|receipt| receipt.total_tokens).unwrap_or(0),
        // Cache quad + cost are stamped at cell finalize from the base
        // sample's run row — not derivable from the receipt alone.
        cached_input_tokens: 0,
        cache_write_tokens: 0,
        cache_miss_tokens: 0,
        cache_breakdown_calls: 0,
        estimated_cost_usd: None,
        pricing_revision: None,
        failure_reason: if reasons.is_empty() {
            None
        } else {
            Some(reasons.join("; "))
        },
        failure_category,
        // The cause of each failed call, and the count per cause: the
        // cell's own record of what went wrong, so "how many of my
        // failures were the environment's" is one query.
        scoring_details: json!({
            "failure_origin": failure_origin,
            "allowed_tools": allowed,
            "used_tools": used_tools,
            "tool_failure_counts": tool_failures
                .counts
                .iter()
                .map(|(cause, count)| ((*cause).to_string(), json!(count)))
                .collect::<serde_json::Map<String, serde_json::Value>>(),
            "tool_failures": tool_failures
                .calls
                .iter()
                .map(|(tool, cause)| json!({"tool": tool, "cause": cause}))
                .collect::<Vec<_>>(),
            "workflow": {
                "iteration_count": receipt
                    .map(|receipt| {
                        receipt
                            .events
                            .iter()
                            .filter_map(|event| event.iteration)
                            .max()
                            .map(|iteration| iteration + 1)
                            .unwrap_or(0)
                    })
                    .unwrap_or(0),
                "tool_call_count": receipt.map(|receipt| receipt.total_tool_calls).unwrap_or(0),
                "failed_tool_call_count": receipt
                    .map(|receipt| receipt.tool_calls.iter().filter(|call| call.success == Some(false)).count())
                    .unwrap_or(0),
                "changed_paths": changed_paths,
                "verification_count": verification_results.len(),
            },
            "rules": task.scoring_rules,
            "failed_rules": rule_verdicts
                .iter()
                .map(|verdict| json!({"rule": verdict.rule, "detail": verdict.detail}))
                .collect::<Vec<_>>(),
            "verification_commands": verification_results.iter().map(|r| {
                json!({
                    "command": r.command,
                    "success": r.success,
                    "exit_code": r.exit_code,
                })
            }).collect::<Vec<_>>(),
        }),
        created_at: now,
        updated_at: now,
    }
}

/// Tool-call rules: the allowlist, the construct gates (`expected_tools`,
/// `forbidden_tools`), the external-reward threshold, and the per-tool call cap.
fn apply_tool_rules(
    task: &BenchmarkTask,
    receipt: Option<&FlightReceipt>,
    used_tools: &[String],
    successful_tools: &[String],
    passed: &mut bool,
    rule_verdicts: &mut Vec<RuleVerdict>,
    reasons: &mut Vec<String>,
) {
    // expected_tools: an array of tool names that must ALL have been called
    // SUCCESSFULLY. The construct gate for harness-ability tasks: a swarm
    // task must show the big brain actually delegating
    // (`swarm_spawn`/`swarm_apply`), a consult task must show the reach-up
    // (`consult`) — without the gate, a model could produce the right final
    // workspace/answer by doing everything itself and still pass, which would
    // measure isolated ability, not ability *within* the harness. Requires a
    // receipt (tool calls are only persisted there); no receipt fails the
    // rule explicitly. A call that FAILED is not the construct: the receipt
    // records the tool's own error status, so a model that called the tool
    // and got an error has not delegated — the same line the sibling
    // `requires_subagent` rule takes ("a refused or failed delegation
    // attempt is not a delegation"). The reason says which it was, so the
    // operator can tell "never tried" from "tried and failed".
    if let Some(expected_tools) =
        rule_value(&task.scoring_rules, "expected_tools").and_then(|value| value.as_array())
    {
        for expected in expected_tools {
            if let Some(expected_name) = expected.as_str() {
                let used = successful_tools.iter().any(|tool| tool == expected_name);
                *passed &= used;
                if !used {
                    let detail = match failed_call_cause(receipt, expected_name) {
                        Some((cause, excerpt)) => format!(
                            "tool '{expected_name}' was called but the call failed ({}: {excerpt})",
                            crate::tool_failure::describe(cause)
                        ),
                        None => format!("tool '{expected_name}' was never called"),
                    };
                    fail_rule(rule_verdicts, reasons, "expected_tools", detail);
                }
            }
        }
    }

    // forbidden_tools: the inverse of expected_tools — an array of tool
    // names that must NOT appear among the receipt's recorded tool calls.
    // The construct gate for control goals: a task whose correct planning
    // answer is "this does not decompose — work sequentially" fails when the
    // model forces a fan-out anyway. Requires a receipt, like expected_tools.
    // The attempt is the violation: a forbidden call that failed still
    // shows the model reaching for the path it was told not to take (the
    // inverse of `expected_tools`, which needs the work to have happened).
    if let Some(forbidden_tools) =
        rule_value(&task.scoring_rules, "forbidden_tools").and_then(|value| value.as_array())
    {
        for forbidden in forbidden_tools {
            if let Some(forbidden_name) = forbidden.as_str() {
                let used = used_tools.iter().any(|tool| tool == forbidden_name);
                *passed &= !used;
                if used {
                    fail_rule(
                        rule_verdicts,
                        reasons,
                        "forbidden_tools",
                        format!("forbidden tool '{forbidden_name}' was called"),
                    );
                }
            }
        }
    }

    // external_reward: score a cell by a reward the executor stamped into the
    // receipt's metadata (`reward`) — the external-harness path, where the
    // isolated container's verifier is the grading instrument and the
    // host-side rules have no workspace to inspect. The rule value is the
    // minimum accepted reward (`true` → 1.0); a missing reward fails the
    // rule explicitly, since an absent verdict is not a pass.
    if let Some(min_reward) =
        external_reward_threshold(rule_value(&task.scoring_rules, "external_reward"))
    {
        let reward = receipt
            .and_then(|receipt| receipt.metadata.get("reward"))
            .and_then(|value| value.as_f64());
        let ok = reward.is_some_and(|reward| reward >= min_reward);
        *passed &= ok;
        if !ok {
            let reward_detail = match reward {
                Some(reward) => {
                    format!("external reward {reward} below the required {min_reward}")
                }
                None => "receipt carries no external reward (the harness run failed or \
                         produced no verifier result)"
                    .to_string(),
            };
            fail_rule(rule_verdicts, reasons, "external_reward", reward_detail);
        }
    }

    // max_tool_call_counts: an object mapping tool name → the maximum number
    // of times that tool may be called. The budget gate for swarm tasks
    // (docs/grug-swarm.md §4): `{"swarm_spawn": 1}` asserts
    // exactly one wave when paired with `expected_tools: ["swarm_spawn"]` —
    // the 3-up shape's whole point is a small first wave, so a planner that
    // fans out wave after wave fails even when the artifact lands. Requires
    // a receipt, like expected_tools. A cap counts ATTEMPTS: a call that
    // failed still spent the budget.
    if let Some(max_counts) =
        rule_value(&task.scoring_rules, "max_tool_call_counts").and_then(|value| value.as_object())
    {
        for (tool_name, max) in max_counts {
            if let Some(max_calls) = max.as_u64() {
                let count = used_tools.iter().filter(|tool| *tool == tool_name).count() as u64;
                *passed &= count <= max_calls;
                if count > max_calls {
                    fail_rule(
                        rule_verdicts,
                        reasons,
                        "max_tool_call_counts",
                        format!(
                            "tool '{tool_name}' was called {count} time(s); the cap is {max_calls}"
                        ),
                    );
                }
            }
        }
    }
}

/// Delegation-shape rules: the fan-out cap, the induced-parallelism floor,
/// and the `subagent_used` stamp.
fn apply_delegation_rules(
    task: &BenchmarkTask,
    receipt: Option<&FlightReceipt>,
    passed: &mut bool,
    rule_verdicts: &mut Vec<RuleVerdict>,
    reasons: &mut Vec<String>,
) {
    // max_delegated_children: the total number of child tasks delegated
    // across every `swarm_spawn` call (the sum of each call's `tasks` array
    // length) must not exceed this. The small-task gate's scoring half: a
    // one-unit goal delegated as a multi-child fan-out fails even though the
    // work got done — the 3-up efficiency plan measures whether the planner
    // opens only the slots the goal needs. 0 (or a receipt-less run) fails
    // when the rule is present, since any delegation at all breaches it.
    if let Some(max_children) =
        rule_value(&task.scoring_rules, "max_delegated_children").and_then(|value| value.as_u64())
    {
        let delegated: u64 = receipt
            .map(|receipt| {
                receipt
                    .tool_calls
                    .iter()
                    .filter(|call| call.tool_name == "swarm_spawn")
                    .map(|call| {
                        call.arguments
                            .get("tasks")
                            .and_then(|tasks| tasks.as_array())
                            .map(|tasks| tasks.len() as u64)
                            .unwrap_or(0)
                    })
                    .sum()
            })
            .unwrap_or(0);
        *passed &= delegated <= max_children;
        if delegated > max_children {
            fail_rule(
                rule_verdicts,
                reasons,
                "max_delegated_children",
                format!("delegated {delegated} child task(s); the cap is {max_children}"),
            );
        }
    }

    // min_parallel_width: at least one `swarm_spawn` call must fan out ≥ N
    // children in a single wave — the induced-parallelism gate (F-SWARM-08,
    // the receipt-side half of the parallelism-quality metric): a wide-search
    // task only pays off in parallel when the planner actually opens the
    // width, and a planner that serializes (N waves of one child) fails even
    // when the work lands. The complement of `max_delegated_children` (a cap
    // on total fan-out); the measured balance numbers (parallel efficiency,
    // critical path) live in the swarm run's token rollup. Receipt-gated like
    // the other delegation rules. A `swarm_spawn` call that FAILED opened no
    // wave — the same line `expected_tools` takes: the construct needs the
    // work, not the attempt.
    if let Some(min_width) =
        rule_value(&task.scoring_rules, "min_parallel_width").and_then(|value| value.as_u64())
    {
        let widest_wave = receipt
            .map(|receipt| {
                receipt
                    .tool_calls
                    .iter()
                    .filter(|call| call.tool_name == "swarm_spawn" && call.success == Some(true))
                    .map(|call| {
                        call.arguments
                            .get("tasks")
                            .and_then(|tasks| tasks.as_array())
                            .map(|tasks| tasks.len() as u64)
                            .unwrap_or(0)
                    })
                    .max()
                    .unwrap_or(0)
            })
            .unwrap_or(0);
        *passed &= widest_wave >= min_width;
        if widest_wave < min_width {
            fail_rule(
                rule_verdicts,
                reasons,
                "min_parallel_width",
                format!(
                    "widest wave fanned out {widest_wave} child(ren); the task requires at \
                 least {min_width} in parallel in one wave"
                ),
            );
        }
    }

    // requires_subagent: the run's receipt must carry the `subagent_used`
    // metadata stamp — the structural delegation gate for the per-call
    // subagent surface, the single-child sibling of `min_parallel_width`.
    // The stamp is written by the runner only when the trajectory holds a
    // SUCCESSFUL `grug_agent`/`swarm_spawn` call, so a refused or failed
    // delegation attempt is not a delegation. Receipt-gated like the other
    // delegation rules: no receipt fails the rule explicitly — absence of
    // evidence is not evidence of delegation.
    if rule_value(&task.scoring_rules, "requires_subagent")
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
    {
        let delegated = receipt
            .and_then(|receipt| receipt.metadata.get("subagent_used"))
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        *passed &= delegated;
        if !delegated {
            fail_rule(
                rule_verdicts,
                reasons,
                "requires_subagent",
                "the run never delegated — no successful grug_agent/swarm_spawn call is on \
                 the receipt (`subagent_used` unset)"
                    .to_string(),
            );
        }
    }
}

/// The planner-burn budget ceiling (`max_receipt_tokens`); a run with no
/// receipt fails it explicitly.
fn apply_receipt_budget_rule(
    task: &BenchmarkTask,
    receipt: Option<&FlightReceipt>,
    passed: &mut bool,
    rule_verdicts: &mut Vec<RuleVerdict>,
    reasons: &mut Vec<String>,
) {
    // max_receipt_tokens: a ceiling on the run's total receipt tokens — the
    // planner-burn budget assertion (docs/grug-swarm.md §4:
    // the 3-up launch shape must keep the planning bill under a ceiling).
    // A run without a receipt fails the rule explicitly: no receipt means no
    // evidence the budget was honored, not proof of a cheap run.
    if let Some(max_tokens) =
        rule_value(&task.scoring_rules, "max_receipt_tokens").and_then(|value| value.as_u64())
    {
        let total = receipt.map(|receipt| receipt.total_tokens as u64);
        match total {
            Some(total) if total <= max_tokens => {}
            Some(total) => {
                *passed = false;
                fail_rule(
                    rule_verdicts,
                    reasons,
                    "max_receipt_tokens",
                    format!("receipt burned {total} tokens; the budget ceiling is {max_tokens}"),
                );
            }
            None => {
                *passed = false;
                fail_rule(
                    rule_verdicts,
                    reasons,
                    "max_receipt_tokens",
                    "no receipt to check the token budget against".to_string(),
                );
            }
        }
    }
}

/// Content rules, matched against the answer with markdown bold stripped:
/// the engine-line relay check and the substring/value expectations.
fn apply_response_rules(
    task: &BenchmarkTask,
    receipt: Option<&FlightReceipt>,
    response_text: Option<&str>,
    passed: &mut bool,
    rule_verdicts: &mut Vec<RuleVerdict>,
    reasons: &mut Vec<String>,
) {
    // expected_tool_line: an object `{tool, prefix}` — the relay-fidelity
    // check for harness tools whose result carries a machine-graded line
    // (the `router_probe` tool's `ROUTING:` line). The scorer finds the named
    // tool's recorded result, takes the LAST line starting with `prefix`, and
    // requires the final response to contain that exact line. Engine-agnostic:
    // whichever engine the generation wired, the model must report ITS
    // decisions — the engine's own output is permanently recorded in the
    // receipt, so engine-vs-contract disagreements stay auditable without
    // making the cell fail on a config-dependent expectation.
    if let Some(relay) =
        rule_value(&task.scoring_rules, "expected_tool_line").and_then(|value| value.as_object())
    {
        let tool_name = relay.get("tool").and_then(|value| value.as_str());
        let prefix = relay
            .get("prefix")
            .and_then(|value| value.as_str())
            .unwrap_or("ROUTING:");
        let engine_line = receipt.and_then(|receipt| {
            receipt
                .tool_calls
                .iter()
                .filter(|call| tool_name.is_some_and(|name| call.tool_name == name))
                .filter_map(|call| call.result_text.as_deref())
                .flat_map(|text| text.lines().rev())
                .find_map(|line| {
                    let trimmed = line.trim();
                    trimmed.starts_with(prefix).then(|| trimmed.to_string())
                })
        });
        let relayed = engine_line
            .as_ref()
            .is_some_and(|line| response_text.is_some_and(|text| text.contains(line.as_str())));
        *passed &= relayed;
        match engine_line {
            Some(line) if !relayed => fail_rule(
                rule_verdicts,
                reasons,
                "expected_tool_line",
                format!(
                    "response does not report the engine's '{prefix}' line ('{line}')"
                ),
            ),
            None => fail_rule(
                rule_verdicts,
                reasons,
                "expected_tool_line",
                format!(
                    "tool '{tool_name:?}' produced no '{prefix}' line (the relay check needs the engine's decisions)"
                ),
            ),
            _ => {}
        }
    }

    if let Some(expected) =
        rule_value(&task.scoring_rules, "expected_contains").and_then(|value| value.as_str())
    {
        let contains = response_text.is_some_and(|text| text.contains(expected));
        *passed &= contains;
        if !contains {
            fail_rule(
                rule_verdicts,
                reasons,
                "expected_contains",
                format!(
                    "response missing '{expected}'{}",
                    answer_note(response_text)
                ),
            );
        }
    }
    // expected_contains_all: an array of substrings that must ALL appear in the
    // response. This is the multi-condition form of expected_contains — use it
    // instead of repeating expected_contains in a json!() literal, which
    // silently collapses to the last value (Rust's json! macro deduplicates
    // keys like a real JSON object).
    if let Some(expected_all) =
        rule_value(&task.scoring_rules, "expected_contains_all").and_then(|value| value.as_array())
    {
        let text = response_text.unwrap_or("");
        for expected in expected_all {
            if let Some(expected_str) = expected.as_str() {
                let contains = text.contains(expected_str);
                *passed &= contains;
                if !contains {
                    fail_rule(
                        rule_verdicts,
                        reasons,
                        "expected_contains_all",
                        format!(
                            "response missing '{expected_str}'{}",
                            answer_note(response_text)
                        ),
                    );
                }
            }
        }
    }
    // expected_contains_any: an array of substrings where ANY one must appear
    // in the response. The accept-list form of expected_contains — for a task
    // whose answer has multiple equally-correct surface forms (e.g. a
    // probability written as `0.507` or as `50.7` percent), where a single
    // expected string would fail correct answers over a rigid surface.
    if let Some(expected_any) =
        rule_value(&task.scoring_rules, "expected_contains_any").and_then(|value| value.as_array())
    {
        let text = response_text.unwrap_or("");
        let matched = expected_any.iter().any(|expected| {
            expected
                .as_str()
                .is_some_and(|expected_str| text.contains(expected_str))
        });
        *passed &= matched;
        if !matched {
            fail_rule(
                rule_verdicts,
                reasons,
                "expected_contains_any",
                format!(
                    "response contains none of the {} accepted answer forms{}",
                    expected_any.len(),
                    answer_note(response_text)
                ),
            );
        }
    }
    // expected_values: an object mapping answer labels to accepted numeric
    // values. Each label must appear in the response as `LABEL=<number>` (one
    // or more times) with at least one occurrence matching an accepted value
    // within the relative tolerance; `percent_equivalent` additionally accepts
    // the value scaled ×100 or ÷100 (e.g. a probability written as `50.7`
    // percent instead of `0.507`). The structural form of expected_contains
    // for numeric answers — a fixed string can only enumerate the surface
    // forms seen so far, and real cohorts keep producing new roundings
    // (19.93, 20, 19.9, ...), while a value rule accepts any rounding within
    // tolerance.
    if let Some(expected_values) =
        rule_value(&task.scoring_rules, "expected_values").and_then(|value| value.as_object())
    {
        let text = response_text.unwrap_or("");
        let mut missing = Vec::new();
        for (label, spec) in expected_values {
            let accepted = spec.get("values").and_then(|v| v.as_array());
            let tolerance = spec
                .get("tolerance_ratio")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let percent_equivalent = spec
                .get("percent_equivalent")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let Some(accepted) = accepted else {
                continue;
            };
            let actuals = labeled_values_in_text(text, label);
            let matched = actuals.iter().any(|actual| {
                accepted.iter().any(|a| {
                    a.as_f64().is_some_and(|expected| {
                        value_matches(*actual, expected, tolerance, percent_equivalent)
                    })
                })
            });
            *passed &= matched;
            if !matched {
                missing.push(label.clone());
            }
        }
        if !missing.is_empty() {
            fail_rule(
                rule_verdicts,
                reasons,
                "expected_values",
                format!("response has no value matching {}", missing.join(", ")),
            );
        }
    }
}

/// Verification rules: a required passing verification, the captured-output
/// expectation, and the changed-file requirement.
fn apply_verification_rules(
    task: &BenchmarkTask,
    receipt: Option<&FlightReceipt>,
    verification_results: &[VerificationResult],
    execution_failed: bool,
    passed: &mut bool,
    rule_verdicts: &mut Vec<RuleVerdict>,
    reasons: &mut Vec<String>,
) {
    if rule_value(&task.scoring_rules, "requires_verification")
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
    {
        // Prefer explicit verification command results when available. Fall
        // back to receipt counters (set by the agent's own project.verify
        // tool calls) when no post-run commands were configured.
        let ok = if !verification_results.is_empty() {
            verification_results.iter().all(|result| result.success)
        } else {
            receipt.is_some_and(|receipt| {
                receipt.verification_count > 0 && receipt.verification_failed_count == 0
            })
        };
        *passed &= ok;
        if !ok {
            if let Some(failed) = verification_results.iter().find(|r| !r.success) {
                let excerpt = failed.output.chars().take(120).collect::<String>();
                fail_rule(
                    rule_verdicts,
                    reasons,
                    "requires_verification",
                    format!("verification '{}' failed: {}", failed.command, excerpt),
                );
            } else {
                fail_rule(
                    rule_verdicts,
                    reasons,
                    "requires_verification",
                    "missing passing verification".to_string(),
                );
            }
        }
    }
    // expected_output: run a program in the isolated workspace and check its
    // captured stdout (and stderr) for the expected text. Unlike
    // requires_verification, this measures *output*, not exit code — a program
    // that prints the right value before exiting non-zero still scores — so it
    // fits "write a program that outputs X" without needing a per-task test
    // file. The command runs through the same allowlisted verification runner
    // path (verification.rs), so no new shell-exposure surface is added.
    if let Some(expected) =
        rule_value(&task.scoring_rules, "expected_output").and_then(|value| value.as_str())
    {
        let combined = verification_results
            .iter()
            .map(|result| result.output.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let ok = combined.contains(expected);
        *passed &= ok;
        if !ok && !execution_failed {
            if verification_results.is_empty() {
                fail_rule(
                    rule_verdicts,
                    reasons,
                    "expected_output",
                    "expected_output needs a verification command to run the program".to_string(),
                );
            } else {
                let excerpt = combined.chars().take(120).collect::<String>();
                fail_rule(
                    rule_verdicts,
                    reasons,
                    "expected_output",
                    format!("output missing '{expected}': {excerpt}"),
                );
            }
        }
    }
    if rule_value(&task.scoring_rules, "requires_changed_file")
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
    {
        let ok = receipt.is_some_and(|receipt| receipt.changed_file_count > 0);
        *passed &= ok;
        if !ok {
            fail_rule(
                rule_verdicts,
                reasons,
                "requires_changed_file",
                "missing changed-file record".to_string(),
            );
        }
    }
}

/// Workspace-shape rules: the required changed paths and the protected
/// prefixes a cell may not touch.
fn apply_changed_path_rules(
    task: &BenchmarkTask,
    changed_paths: &[String],
    passed: &mut bool,
    rule_verdicts: &mut Vec<RuleVerdict>,
    reasons: &mut Vec<String>,
) {
    if let Some(required_paths) =
        rule_value(&task.scoring_rules, "required_changed_paths").and_then(|value| value.as_array())
    {
        for required_path in required_paths.iter().filter_map(|value| value.as_str()) {
            let required_path = required_path.trim_start_matches("./");
            if !changed_paths.iter().any(|path| path == required_path) {
                *passed = false;
                fail_rule(
                    rule_verdicts,
                    reasons,
                    "required_changed_paths",
                    format!("missing required changed path '{required_path}'"),
                );
            }
        }
    }
    for protected_path in &task.protected_paths {
        let protected_path = protected_path.trim_matches('/').trim_start_matches("./");
        if protected_path.is_empty() {
            continue;
        }
        for changed_path in changed_paths {
            if changed_path == protected_path
                || changed_path.starts_with(&format!("{protected_path}/"))
            {
                *passed = false;
                fail_rule(
                    rule_verdicts,
                    reasons,
                    "protected_paths",
                    format!(
                        "changed protected path '{changed_path}' (protected prefix '{protected_path}')"
                    ),
                );
            }
        }
    }
}

/// Compute the run's terminal status.
///
/// Status describes **completion** (did the run finish?), not quality. The
/// score/passed/failed columns carry quality and are shown next to the status
/// in the UI. The two dimensions are deliberately separate so a run that
/// executed every cell but answered most wrong is still `complete` with a low
/// score, not `failed`.
///
///   complete — every expected task cell executed (score is how many passed)
///   partial  — fewer cells executed than expected (run was interrupted; the
///              worker may resume it)
///   failed   — nothing ran at all (zero task_runs — an infra failure before
///              any cell executed)
///
/// `expected_total` is `benchmark.tasks.len() * targets.len()`.
/// The minimum accepted reward an `external_reward` rule demands, `None` when
/// the rule is absent or disabled. `true` means the default threshold of 1.0;
/// a number is taken as that threshold.
fn external_reward_threshold(value: Option<&serde_json::Value>) -> Option<f64> {
    match value? {
        serde_json::Value::Bool(true) => Some(1.0),
        value => value.as_f64().filter(|threshold| *threshold >= 0.0),
    }
}

pub fn finalize_run(mut run: BenchmarkRun, expected_total: i64) -> BenchmarkRun {
    update_run_progress(&mut run);
    let executed = run.task_runs.len() as i64;
    run.status = if executed == 0 {
        "failed"
    } else if executed < expected_total {
        "partial"
    } else {
        "complete"
    }
    .to_string();
    let now = Utc::now();
    run.finished_at = Some(now);
    run.updated_at = now;
    run
}

/// Bootstrap confidence interval for a run's pass rate.
///
/// Resamples the task cells with replacement (B=2000 iterations) and reports
/// the 2.5th and 97.5th percentile of the resampled pass-rate distribution as
/// `[ci_low, ci_high]`. Uses a fixed-seed xorshift PRNG (no external dependency)
/// for reproducibility — the CI is descriptive, not security-sensitive.
///
/// For runs with < 2 cells, the CI degenerates to the point estimate.
pub(crate) fn bootstrap_score_ci(task_runs: &[BenchmarkTaskRun]) -> serde_json::Value {
    let n = task_runs.len();
    if n < 2 {
        let score = if n == 1 && task_runs[0].passed {
            1.0
        } else {
            0.0
        };
        return json!({"low": score, "high": score, "samples": n});
    }
    let passes: Vec<bool> = task_runs.iter().map(|tr| tr.passed).collect();
    // xorshift64 PRNG seeded with a fixed constant for reproducibility.
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next_rand = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let b = 2000usize;
    let mut resampled_rates: Vec<f64> = Vec::with_capacity(b);
    for _ in 0..b {
        let mut count = 0u32;
        for _ in 0..n {
            let idx = (next_rand() % n as u64) as usize;
            if passes[idx] {
                count += 1;
            }
        }
        resampled_rates.push(count as f64 / n as f64);
    }
    resampled_rates.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let lo_idx = ((b as f64) * 0.025) as usize;
    let hi_idx = ((b as f64) * 0.975).ceil() as usize;
    let ci_low = resampled_rates[lo_idx.min(b - 1)];
    let ci_high = resampled_rates[hi_idx.min(b - 1)];
    json!({"low": ci_low, "high": ci_high, "samples": n})
}

/// How many of a run's cells are waiting for an operator's verdict.
pub fn pending_review_count(run: &BenchmarkRun) -> i64 {
    run.task_runs
        .iter()
        .filter(|case| case.review_state.as_deref() == Some(REVIEW_STATE_PENDING))
        .count() as i64
}

/// A human review score's domain: 1–10 with at most a tenth of a point (7.2,
/// not 7.25) — finer grain is false precision on a 1–10 scale. `7.2 * 10` is
/// `71.999…` in f64, so the tenth check compares against the rounded value
/// with a tolerance, never float equality.
pub fn valid_review_score(score: f64) -> bool {
    (1.0..=10.0).contains(&score) && ((score * 10.0).round() - score * 10.0).abs() < 1e-6
}

/// Record an operator's verdict on a human-review cell and re-derive the run's
/// progress from it.
///
/// Only a cell that opted into the `human_review` rule (`review_state` is set)
/// takes a verdict: a machine-scored cell's outcome is not negotiable after the
/// fact, or a benchmark could be re-scored into whatever the operator wanted.
/// A cell may be re-reviewed — an operator who looked again outranks their own
/// earlier call, and the note keeps the reason.
pub fn apply_review(
    run: &mut BenchmarkRun,
    task_run_id: &str,
    verdict: &str,
    note: Option<String>,
    reviewed_at: &str,
) -> std::result::Result<(), String> {
    let (verdict, human_score) = if let Some(raw) = verdict.strip_prefix("score:") {
        let rating = raw
            .parse::<f64>()
            .ok()
            .filter(|rating| valid_review_score(*rating))
            .ok_or_else(|| "score must be from 1 to 10, one decimal place at most".to_string())?;
        (
            if rating >= 6.0 {
                REVIEW_STATE_PASS
            } else {
                REVIEW_STATE_FAIL
            },
            Some(rating),
        )
    } else {
        let verdict = match verdict.trim().to_ascii_lowercase().as_str() {
            REVIEW_STATE_PASS => REVIEW_STATE_PASS,
            REVIEW_STATE_FAIL => REVIEW_STATE_FAIL,
            other => {
                return Err(format!(
                    "verdict '{other}' must be '{}' or '{}'",
                    REVIEW_STATE_PASS, REVIEW_STATE_FAIL
                ))
            }
        };
        (verdict, None)
    };
    let now = Utc::now();
    let cell = run
        .task_runs
        .iter_mut()
        .find(|case| case.task_run_id == task_run_id)
        .ok_or_else(|| format!("run {} has no cell '{task_run_id}'", run.run_id))?;
    if cell.review_state.is_none() {
        return Err(format!(
            "cell '{task_run_id}' was scored by a machine rule — it takes no operator verdict"
        ));
    }
    let passed = verdict == REVIEW_STATE_PASS;
    cell.review_state = Some(verdict.to_string());
    cell.review_note = note.filter(|text| !text.trim().is_empty());
    cell.reviewed_at = Some(reviewed_at.to_string());
    cell.passed = passed;
    cell.score = human_score
        .map(|rating| rating / 10.0)
        .unwrap_or(if passed { 1.0 } else { 0.0 });
    cell.status = if passed { "passed" } else { "failed" }.to_string();
    cell.failure_reason = if passed {
        None
    } else {
        Some(format!("operator verdict: {verdict}"))
    };
    cell.failure_category = None;
    cell.updated_at = now;
    update_run_progress(run);
    run.updated_at = now;
    Ok(())
}

pub fn update_run_progress(run: &mut BenchmarkRun) {
    let total = run.task_runs.len() as i64;
    // A pending human-review cell is not a measurement yet: counting it as a
    // failure would score a model on a verdict nobody has given, so it leaves
    // the denominator until an operator decides it.
    let pending = pending_review_count(run);
    let decided = total.saturating_sub(pending);
    run.passed = run.task_runs.iter().filter(|case| case.passed).count() as i64;
    run.failed = decided.saturating_sub(run.passed);
    run.score = if decided == 0 {
        0.0
    } else {
        run.passed as f64 / decided as f64
    };
    // Bootstrap confidence interval for the run's pass rate. Resamples the
    // task cells with replacement (B=2000 iterations) and reports the 2.5th
    // and 97.5th percentile of the resampled pass-rate distribution. Stored
    // in metadata so the UI/CLI can show a CI alongside the point estimate.
    // For runs with < 2 cells, the CI is degenerate (equals the score).
    run.metadata["score_ci"] = bootstrap_score_ci(&run.task_runs);
    // Aggregate typed failure counts so the live queue and run cards can color
    // timeouts without loading per-task detail. Only recounts the categories we
    // know; pre-change rows with NULL categories fall through.
    let mut timeout = 0i64;
    let mut error = 0i64;
    let mut mismatch = 0i64;
    for case in &run.task_runs {
        if case.passed {
            continue;
        }
        match case.failure_category.as_deref() {
            Some(FAILURE_CATEGORY_TIMEOUT) => timeout += 1,
            Some(FAILURE_CATEGORY_ERROR) => error += 1,
            Some(FAILURE_CATEGORY_MISMATCH) => mismatch += 1,
            _ => {}
        }
    }
    run.metadata["failure_summary"] = json!({
        "timeout": timeout,
        "error": error,
        "mismatch": mismatch,
    });
    // Who produced each cell's verdict. A cell the harness could not execute
    // (an unresolvable fixture, a provider outage, a missing external
    // harness) still counts as a failure in the score, but it measured no
    // model — the run now says how much of it was actually measured, so a
    // suite's 0% can be read as "unranked" instead of "unranked and
    // unattributable".
    let mut model_cells = 0usize;
    let mut harness_cells = 0usize;
    let mut timeout_cells = 0usize;
    let mut unknown_cells = 0usize;
    for case in &run.task_runs {
        match failure_origin_of(case) {
            ORIGIN_MODEL => model_cells += 1,
            ORIGIN_HARNESS => harness_cells += 1,
            ORIGIN_TIMEOUT => timeout_cells += 1,
            _ => unknown_cells += 1,
        }
    }
    run.metadata["cell_origins"] = json!({
        "model": model_cells,
        "harness": harness_cells,
        "timeout": timeout_cells,
        "unknown": unknown_cells,
    });
    run.metadata["verdict_cells"] = json!(model_cells);
    // The verdict-scoped score: the pass rate over the cells that measured
    // the model. A run whose every cell was harness-blocked reports 0.0 —
    // the same shape as a model that got everything wrong — so the honest
    // number rides beside it, and it is null when no cell reached the
    // model at all.
    let model_passed = run
        .task_runs
        .iter()
        .filter(|case| case.passed && failure_origin_of(case) == ORIGIN_MODEL)
        .count();
    run.metadata["verdict_score"] = json!({
        "passed": model_passed,
        "pass_rate": if model_cells > 0 {
            json!(model_passed as f64 / model_cells as f64)
        } else {
            json!(null)
        },
    });
    // Aggregate token usage across all task runs so run cards and the API
    // surface totals without re-reading every task row.
    let mut prompt_tokens = 0u64;
    let mut completion_tokens = 0u64;
    let mut total_tokens = 0u64;
    for case in &run.task_runs {
        prompt_tokens = prompt_tokens.saturating_add(case.prompt_tokens as u64);
        completion_tokens = completion_tokens.saturating_add(case.completion_tokens as u64);
        total_tokens = total_tokens.saturating_add(case.total_tokens as u64);
    }
    run.metadata["token_summary"] = json!({
        "prompt_tokens": prompt_tokens,
        "completion_tokens": completion_tokens,
        "total_tokens": total_tokens,
    });
    run.updated_at = Utc::now();
}

/// The scorecard's economy block: what the run cost, how much cache it
/// caught, how long cells took, and what it wasted. Every fact renders only
/// when its inputs exist — priced floor with unpriced cells disclosed,
/// coverage-honest cache rate over the cells' quads, and "n/a" for the rest;
/// absent data never reads as a measured zero.
fn economy_line(run: &BenchmarkRun) -> String {
    if run.task_runs.is_empty() {
        return String::new();
    }
    let mut priced = 0.0f64;
    let mut unpriced_cells = 0usize;
    let mut prompt = 0u64;
    let mut cached = 0u64;
    let mut reported = 0u64;
    let mut durations: Vec<f64> = Vec::new();
    let mut tool_calls = 0i64;
    let mut failed_tools = 0i64;
    let mut passed_tokens = 0u64;
    let mut passed_cells = 0usize;
    for cell in &run.task_runs {
        match cell.estimated_cost_usd {
            Some(cost) => priced += cost,
            None if cell.total_tokens > 0 => unpriced_cells += 1,
            None => {}
        }
        prompt += cell.prompt_tokens as u64;
        cached += cell.cached_input_tokens as u64;
        reported += cell.cache_breakdown_calls as u64;
        if let Some(ms) = cell.duration_ms {
            durations.push(ms.max(0) as f64);
        }
        tool_calls += cell.tool_call_count;
        failed_tools += cell.scoring_details["workflow"]["failed_tool_call_count"]
            .as_i64()
            .unwrap_or(0);
        if cell.passed {
            passed_tokens += cell.total_tokens as u64;
            passed_cells += 1;
        }
    }
    let cost = match (priced, unpriced_cells) {
        (0.0, 0) => "Cost: unknown".to_string(),
        (0.0, n) => format!("Cost: unknown ({n} unpriced cell(s))"),
        (p, 0) => format!("Cost: ${p:.4}"),
        (p, n) => format!("Cost: ${p:.4} priced floor ({n} unpriced cell(s))"),
    };
    let cache = if reported > 0 && prompt > 0 {
        format!("Cache: {:.1}% hit", cached as f64 * 100.0 / prompt as f64)
    } else {
        "Cache: n/a".to_string()
    };
    let clock = if durations.is_empty() {
        "Wall-clock: n/a".to_string()
    } else {
        durations.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let p50 = durations[durations.len() / 2] / 1000.0;
        let p95 = durations[((durations.len() * 95) / 100).min(durations.len() - 1)] / 1000.0;
        format!("Wall-clock: p50 {p50:.1}s / p95 {p95:.1}s per cell")
    };
    let mut out = format!("Economy: {cost} · {cache} · {clock}\n");
    let tools = if tool_calls > 0 {
        let rate = failed_tools.max(0) as f64 * 100.0 / tool_calls as f64;
        format!("Tools: {tool_calls} call(s), {failed_tools} failed ({rate:.1}%)")
    } else {
        "Tools: n/a".to_string()
    };
    let solve = if passed_cells > 0 {
        format!(
            "Tokens to solve: mean {} over {passed_cells} passed cell(s)",
            passed_tokens / passed_cells as u64
        )
    } else {
        "Tokens to solve: n/a (no passed cells)".to_string()
    };
    out.push_str(&format!("Waste: {tools} · {solve}\n\n"));
    out
}

pub fn render_scorecard(run: &BenchmarkRun, benchmark: &BenchmarkDefinition) -> BenchmarkScorecard {
    let token_summary = run
        .metadata
        .get("token_summary")
        .cloned()
        .unwrap_or(json!({}));
    let total_tokens = token_summary
        .get("total_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let prompt_tokens = token_summary
        .get("prompt_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let completion_tokens = token_summary
        .get("completion_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let token_line = if total_tokens > 0 {
        format!(
            "Tokens: {} total ({} prompt + {} completion)\n\n",
            total_tokens, prompt_tokens, completion_tokens
        )
    } else {
        String::new()
    };
    // Confidence interval line (bootstrap CI computed in update_run_progress).
    // Only rendered when the run was measured with repetition (`samples > 1`):
    // with a single execution per cell the bootstrap over cell outcomes is a
    // lower bound at best, so the point score is presented with an explicit
    // "no confidence interval" caveat instead of a CI that overstates it.
    let samples = run
        .metadata
        .get("samples")
        .and_then(|v| v.as_u64())
        .unwrap_or(1);
    let ci = run.metadata.get("score_ci").cloned().unwrap_or(json!({}));
    let ci_low = ci.get("low").and_then(|v| v.as_f64());
    let ci_high = ci.get("high").and_then(|v| v.as_f64());
    let ci_line = if samples > 1 {
        match (ci_low, ci_high) {
            (Some(lo), Some(hi)) => format!("95% CI: [{:.2}, {:.2}]\n", lo, hi),
            _ => String::new(),
        }
    } else {
        String::new()
    };
    let samples_line = if samples > 1 {
        format!("Samples per task: {} (maj@k)\n", samples)
    } else {
        // The single-sample caveat is the honesty fix: a point score with no
        // error bar stops masquerading as a measurement.
        "Samples per task: 1 — point score only, no confidence interval\n".to_string()
    };
    let now = Utc::now();
    let summary = format!("{token_line}{}", economy_line(run));
    // How much of the run measured the model. A cell the harness could not
    // execute still counts as a failure, but it produced no model verdict —
    // the scorecard says so, so a 0% run reads as "unranked" rather than
    // "the model cannot do this".
    let verdict_cells = run
        .task_runs
        .iter()
        .filter(|case| failure_origin_of(case) == ORIGIN_MODEL)
        .count();
    let harness_cells = run
        .task_runs
        .iter()
        .filter(|case| failure_origin_of(case) == ORIGIN_HARNESS)
        .count();
    let timeout_cells = run
        .task_runs
        .iter()
        .filter(|case| failure_origin_of(case) == ORIGIN_TIMEOUT)
        .count();
    let unattributed_cells = run.task_runs.len() - verdict_cells - harness_cells - timeout_cells;
    let verdict_line = if run.task_runs.is_empty() {
        String::new()
    } else {
        format!(
            "Verdicts: {verdict_cells} of {} cell(s) measured the model ({harness_cells} harness-blocked, {timeout_cells} timed out, {unattributed_cells} unattributed)\n",
            run.task_runs.len()
        )
    };
    let mut markdown = format!(
        "# Benchmark Scorecard\n\nBenchmark: {} ({})\nRun: {}\nStatus: {}\nScore: {:.2}\n{}{}Passed: {}\nFailed: {}\n{}{}| Target | Task | Allowed tools | Selected | Score | Status | Category | Tokens | Receipt | Failure |\n|---|---|---|---|---:|---|---|---|---|---|\n",
        benchmark.name,
        benchmark.benchmark_id,
        run.run_id,
        run.status,
        run.score,
        ci_line,
        samples_line,
        run.passed,
        run.failed,
        verdict_line,
        summary
    );
    for case in &run.task_runs {
        let task_name = benchmark
            .tasks
            .iter()
            .find(|task| task.task_id == case.task_id)
            .map(|task| task.name.as_str())
            .unwrap_or(case.task_id.as_str());
        let allowed_tools = benchmark
            .tasks
            .iter()
            .find(|task| task.task_id == case.task_id)
            .map(|task| {
                if task.allowed_tools.is_empty() {
                    "none".to_string()
                } else {
                    task.allowed_tools.join(", ")
                }
            })
            .unwrap_or_default();
        let tokens = if case.total_tokens > 0 {
            case.total_tokens.to_string()
        } else {
            String::new()
        };
        markdown.push_str(&format!(
            "| {} | {} | {} | {} | {:.2} | {} | {} | {} | {} | {} |\n",
            case.target_agent,
            task_name,
            allowed_tools,
            case.selected_agent.as_deref().unwrap_or(""),
            case.score,
            case.status,
            case.failure_category.as_deref().unwrap_or(""),
            tokens,
            case.receipt_id.as_deref().unwrap_or(""),
            case.failure_reason.as_deref().unwrap_or("")
        ));
    }

    BenchmarkScorecard {
        scorecard_id: format!("scorecard:{}:markdown", run.run_id),
        run_id: run.run_id.clone(),
        format: "markdown".to_string(),
        content: markdown,
        summary_json: json!({
            "benchmark_id": run.benchmark_id,
            "run_id": run.run_id,
            "score": run.score,
            "score_ci": run.metadata.get("score_ci").cloned().unwrap_or(json!({})),
            "samples": run.metadata.get("samples").cloned().unwrap_or(json!(1)),
            "passed": run.passed,
            "failed": run.failed,
            "targets": run.target_agents,
            "temperature": run.metadata.get("temperature").cloned().unwrap_or(json!(null)),
            "max_turns": run.metadata.get("max_turns").cloned().unwrap_or(json!(null)),
            "definition_version": run.metadata.get("definition_version").cloned().unwrap_or(json!(null)),
            "failure_summary": run.metadata.get("failure_summary").cloned().unwrap_or(json!({})),
            "cell_origins": run.metadata.get("cell_origins").cloned().unwrap_or(json!({})),
            "verdict_cells": run.metadata.get("verdict_cells").cloned().unwrap_or(json!(0)),
            "token_summary": run.metadata.get("token_summary").cloned().unwrap_or(json!({})),
        }),
        created_at: now,
        updated_at: now,
    }
}

pub fn new_run(benchmark_id: &str, target_agents: Vec<String>) -> BenchmarkRun {
    let now = Utc::now();
    BenchmarkRun {
        run_id: Uuid::new_v4().to_string(),
        benchmark_id: benchmark_id.to_string(),
        status: "running".to_string(),
        target_agents,
        started_at: now,
        finished_at: None,
        score: 0.0,
        passed: 0,
        failed: 0,
        metadata: json!({}),
        created_at: now,
        updated_at: now,
        definition_version: None,
        label: None,
        task_runs: Vec::new(),
    }
}
