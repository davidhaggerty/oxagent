//! The split phases of `run_reasoning_loop`: one module per phase, each a
//! verbatim move out of the orchestrator so the loop body reads as the
//! audit's shape — prepare the iteration, process the tool branch, walk
//! the final-answer gates (`final_gates`), then run the post-loop audit.
//! Each phase takes the mutable state it owns as parameters; nothing is
//! reshuffled between phases.
//!
//! The per-phase context structs overlap on purpose. The four here share
//! `request`, `iteration`, `llm_messages`, `holds`, `trajectory` and
//! `emitter` — five of those six are declared byte-identically — but their
//! remaining fields barely intersect: merging `IterationContext` with
//! `ToolBranchContext` would produce a 23-field struct where each phase
//! reads 15 and 17 of it, and `FinalAnswerContext` needs neither
//! `llm_messages` nor `trajectory` at all. A merged context would trade a
//! compiler error for a dozen unread fields per phase, which is the one
//! thing per-phase state exists to prevent. The differences that do exist
//! are deliberate: `TurnAccountingContext` borrows `llm_messages`
//! immutably so the accounting phase cannot reorder the transcript. Merge
//! two contexts only when one phase's field set actually converges on the
//! other's.

use super::*;
use crate::runner::holds::{MAX_CONSECUTIVE_COMPACTION_FAILURES, MAX_HOST_PROBE_NUDGES};
use crate::turn_source::{ModelTurn, TurnSource};

/// Context-pressure tiers for the wind-down nudge: warn once at this
/// fraction of the budget, escalate to stop-now at the critical one.
/// Caps the tool-branch thrash tripwires enforce.
const MAX_REPEATED_TOOL_FAILURE_NUDGES: u8 = 2;
/// How many failures of one CALL CLASS (same tool, same failure line) the
/// stall guard tolerates before it nudges. Six, not three: three is the
/// repeated-IDENTICAL-call cadence (ZCode's reminder threshold, dsh's first
/// rung on identical arguments), and a class signature is far weaker evidence
/// than an identical call — one binary can fail six times on six unrelated
/// jobs in an ordinary test-and-fix stretch. A wall that survives six
/// same-line failures with the iteration budget still open is worth one
/// advisory, and the budget stays the backstop.
const FAILURE_SIGNATURE_STALL_REPEATS: u8 = 6;
const RECENT_FAILED_RING: usize = 3;
const MAX_REPEATED_TOOL_SUCCESS_NUDGES: u8 = 2;
const PRESSURE_WARN_FRACTION: f32 = 0.80;
const PRESSURE_CRITICAL_FRACTION: f32 = 0.95;

/// The proactive planning nudge's work arm: a run without an objective must
/// have passed this iteration (the advisory ladder's first rung) and executed
/// at least this many tool calls before the one-shot nudge fires — multi-step
/// work is visible by then; a single-shot ask never reaches either bound.
const PLANNING_NUDGE_WORK_ITERATION: usize = 3;
const PLANNING_NUDGE_MIN_TOOL_CALLS: usize = 3;

fn tool_completion_event(iteration: usize, call_id: &str, result: &ToolResult) -> OxLoopEvent {
    let exit_code = (result.tool_name == "process_exec")
        .then(|| shared::activity::activity_exit_code(result))
        .flatten();
    let reason = result.error.as_deref().map(|error| {
        let error = error.strip_prefix("Tool error: ").unwrap_or(error);
        if error == "tool_not_available" {
            "tool_not_available"
        } else if error.starts_with("Path '")
            && error.contains("is masked (operator credentials/state)")
        {
            "masked_operator_state"
        } else if result.tool_name == "memory_query"
            && (error.starts_with("Memory error: Failed to prepare query: no such column:")
                || error.starts_with("Memory error: Failed to prepare query: no such table:"))
        {
            "query_schema_mismatch"
        } else if error.starts_with("Invalid params for ") {
            "invalid_arguments"
        } else if error.starts_with("Plan mode is active") {
            "plan_mode_denied"
        } else if error.starts_with("tool call timed out after ") {
            "tool_timeout"
        } else if exit_code.is_some_and(|code| code != 0) {
            "process_exit"
        } else {
            "tool_error"
        }
    });
    let outcome = if reason.is_some() { "error" } else { "success" };
    let verb = if reason.is_some() {
        "failed"
    } else {
        "completed"
    };
    OxLoopEvent::new(
        "oxloop.tool.completed",
        Some(iteration),
        format!("Tool {} {verb}", result.tool_name),
    )
    .with_payload(serde_json::json!({
        "tool_call_id": call_id,
        "tool_name": result.tool_name,
        "outcome": outcome,
        "reason_code": reason,
        "exit_code": exit_code,
    }))
}

impl Agent {
    /// Emit this batch's tool results into the transcript: one message per
    /// result, the activity event for each, the progressive-disclosure footer
    /// for a tool's first result, and the truncation accounting. Deferred
    /// footers ride AFTER the results — a system message between two tool
    /// responses of the same assistant turn is a protocol violation that
    /// strict providers reject with a 400.
    pub(crate) async fn emit_tool_results(
        &self,
        ctx: &mut ToolBranchContext<'_>,
        executed_tools: Vec<(ToolCall, ToolResult, shared::types::ToolCallTiming)>,
        step: &mut TrajectoryStep,
        deferred_footers: &mut Vec<String>,
    ) -> Result<()> {
        // The iteration's rows land as ONE batched transaction after the
        // loop — the per-row commits were the dominant write-amplification
        // term (the same pages rewritten to the WAL once per tiny tx).
        let mut tool_rows: Vec<Message> = Vec::with_capacity(executed_tools.len());
        for (tool_call, tool_result, timing) in executed_tools {
            let tool_call_id = tool_call.id.clone();
            // Tier B of the progressive-disclosure plan (PC-11): the wire
            // schema carries only the one-line summary, so the first result
            // of each tool this run delivers the full contract through the
            // deferred-footer channel — after the batch's tool responses
            // (never between a call and its responses). The pill-armed
            // `GRUG_FULL_CONTRACT_TOOLS` already carry their full text on
            // the wire; their footer then repeats once, harmlessly.
            if ctx.holds.briefed_tools.insert(tool_call.name.clone()) {
                if let Some(tool) = self.tools.get(&tool_call.name) {
                    let prose = tool.schema().description;
                    if !prose.trim().is_empty() {
                        deferred_footers
                            .push(format!("[{} tool reference]\n{}", tool_call.name, prose));
                    }
                }
            }
            step.tool_results.push(tool_result.clone());
            // The call's own window rides the step so the durable receipt can
            // stamp this call instead of the iteration it ran inside.
            step.tool_timings.push(timing);
            self.update_oxloop_run(ctx.request.session_id, |run| {
                if let Some(active_step) = run.steps.last_mut() {
                    active_step.tool_results.push(tool_result.clone());
                }
            })
            .await;
            self.push_oxloop_event(
                ctx.request.session_id,
                tool_completion_event(ctx.iteration, &tool_call_id, &tool_result),
            )
            .await;
            // A background launch is the one tool result that is not the
            // end of the story — stamp the start so the run strip and the
            // event log show the job from the turn that launched it.
            if let Some(job_id) = tool_result
                .data
                .as_ref()
                .and_then(|data| data.get("background_job_id"))
                .and_then(serde_json::Value::as_str)
            {
                self.push_oxloop_event(
                    ctx.request.session_id,
                    OxLoopEvent::new(
                        "oxloop.process.job.started",
                        Some(ctx.iteration),
                        format!("Background job launched: {job_id}"),
                    )
                    .with_payload(serde_json::json!({
                        "job_id": job_id,
                        "state": "running",
                    })),
                )
                .await;
            }

            // The persisted Message stores the wire view — bounded by
            // the same `max_tool_output_chars` the compiled request
            // serves, full output spooled at persist time — so a
            // multi-hundred-KB tool body never lands in the database
            // row. The model-visible slice is the same head+tail shape
            // history serves on later turns, spool pointer included.
            // A read of the spool itself is served at the raised
            // spool bound instead: the spool is where the cap sent the
            // full output, so capping its read spools the spool.
            let max = row_tool_output_cap(
                ctx.loop_overrides.max_tool_output_chars,
                result_is_spool_read(&tool_result),
            );
            // External results carry a provenance label; a failed call's text is
            // harness-authored, so it is not labeled as untrusted content.
            let full_output = if tool_result.error.is_some() {
                tool_result_content(&tool_result.output)
            } else {
                super::support::label_external_tool_result(
                    &tool_result.tool_name,
                    tool_result_content(&tool_result.output),
                )
            };
            let full_chars = full_output.chars().count();
            let content = self
                .persist_tool_result_view(
                    ctx.request.session_id,
                    &tool_call_id,
                    &tool_result.tool_name,
                    full_output,
                    max,
                )
                .await;
            if full_chars > max {
                ctx.holds.truncated_tool_results =
                    ctx.holds.truncated_tool_results.saturating_add(1);
            }
            let output_for_llm = content.clone();

            tool_rows.push(Message {
                id: None,
                role: MessageRole::Tool,
                content,
                timestamp: Utc::now(),
                tool_calls: None,
                tool_results: Some(vec![
                    memory::storage_compaction::compact_tool_result_for_storage(&tool_result),
                ]),
                attachments: Vec::new(),
                tool_call_id: Some(tool_call_id.clone()),
                reasoning_content: None,
                reasoning_ms: None,
                model: None,
                held: false,
                origin: None,
            });

            ctx.llm_messages.push(ChatMessage {
                role: "tool".to_string(),
                content: MessageContent::text(output_for_llm),
                tool_call_id: Some(tool_call_id),
                ..Default::default()
            });

            if self.tools.is_mutation(&tool_call.name) {
                if let Some(footer) = self.mutation_verifier_footer(ctx.request.session_id).await {
                    deferred_footers.push(footer);
                }
            }

            // Output-size-lever hint (G7): fires on the reads that
            // got truncated, not only after an empty response. The
            // per-result marker names one split; a run hitting the
            // threshold is fighting the cap, and both audiences need
            // to hear it — the model gets the narrow next step, the
            // operator gets the lever. Rides the deferred-footer
            // channel so it never lands between a tool call and its
            // responses.
            if ctx.holds.truncated_tool_results >= TRUNCATION_PRESSURE_THRESHOLD
                && !ctx.holds.truncation_hint_fired
            {
                ctx.holds.truncation_hint_fired = true;
                let hint = format!(
                    "Tool output has been truncated {} times this run at the \
                 {}-char cap. Take the narrowest next step: page `read` with \
                 start_line/end_line for the omitted middle, `read` the spool \
                 path named in a truncation marker for full output, or narrow \
                 the command (head/tail, a filtered grep) — do not re-read the \
                 same span at the same width. Operator lever: raise the cap \
                 (`PATCH /api/v1/sessions/:id/max-tool-output-chars` or \
                 `[agent] max_tool_output_chars`) or clear the pin so it \
                 auto-scales with the model's context window.",
                    ctx.holds.truncated_tool_results, max,
                );
                deferred_footers.push(hint);
                self.push_oxloop_event(
                    ctx.request.session_id,
                    OxLoopEvent::new(
                        "oxloop.tool_output.truncation_pressure",
                        Some(ctx.iteration),
                        format!(
                            "Tool output truncated {} times at the {}-char cap — \
                         output-size levers named in the thread",
                            ctx.holds.truncated_tool_results, max,
                        ),
                    )
                    .with_payload(serde_json::json!({
                        "truncated_results": ctx.holds.truncated_tool_results,
                        "cap": max,
                    })),
                )
                .await;
            }
        }

        // One commit for the iteration's whole result batch — the rows were
        // accumulated per result above so they land in tool order.
        let call_ids: Vec<_> = tool_rows
            .iter()
            .map(|row| row.tool_call_id.clone())
            .collect();
        let ids = self
            .memory
            .append_messages(ctx.request.session_id, tool_rows)
            .await;
        for (message_id, tool_call_id) in ids.into_iter().zip(call_ids) {
            if tool_call_id.is_some() {
                ctx.emitter.emit(AgentActivity::TranscriptCommitted {
                    message_id,
                    tool_call_id,
                });
            }
        }

        Ok(())
    }
}

impl Agent {
    /// Everything the loop runs after its iteration budget is spent and
    /// before the run clears: the bounded tool-free reconciliation turn
    /// (a budget-death model that made useful changes gets one chance to
    /// report them instead of ending with a generic failure sentence),
    /// the max-iterations fallback answer, the terminal audit persist, and
    /// the budget-death diagnostic. The caller keeps the run clear, the
    /// active-run guard defuse, and the terminal files/commits attach —
    /// they belong to the return path, not the audit.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn post_loop_audit(
        &self,
        request: &PromptRunRequest<'_>,
        turn_source: &dyn TurnSource,
        llm_messages: &mut Vec<ChatMessage>,
        budget: &IterationBudget,
        emitter: &crate::activity::ActivityEmitter,
        trajectory: &mut TrajectoryRecord,
        final_response: &mut AgentResponse,
        files_touched: &std::collections::BTreeSet<String>,
        exec_commands: &[String],
    ) -> Result<()> {
        if trajectory.finished_at.is_none() {
            // Give the model one bounded, tool-free reconciliation turn after
            // a tool-bearing iteration consumes the configured budget. This
            // mirrors the reliable finalization boundary used by mature agent
            // harnesses: a model that made useful changes gets one chance to
            // report them instead of ending with a generic failure sentence.
            // The turn cannot mutate or inspect anything because its tool
            // schema list is empty, and it is never repeated.
            //
            // The envelope carries harness-recorded ground truth (turns used
            // vs cap, tool calls executed) because the tool-free turn cannot
            // re-derive any count — a final summary that guesses artifact
            // counts is unverifiable at exactly the moment accuracy matters
            // most.
            let tool_calls_executed: usize = trajectory
                .steps
                .iter()
                .map(|step| step.tool_calls.len())
                .sum();
            let (turns_used, turn_cap) = (budget.used_turns(), budget.max_turns());
            let turns_used_label = turns_used.to_string();
            // A run with no ceiling must never report "0 turns" as its cap —
            // the substitution is operator-facing, so the uncapped case reads
            // as what it is.
            let turn_cap_label = if budget.has_turn_cap() {
                turn_cap.to_string()
            } else {
                "no limit".to_string()
            };
            let tool_calls_label = tool_calls_executed.to_string();
            self.apply_recovery_route(
                request,
                llm_messages,
                shared::recovery::RecoveryEvent::BudgetReconcile,
                1,
                &[
                    ("{turns_used}", turns_used_label.as_str()),
                    ("{turn_cap}", turn_cap_label.as_str()),
                    ("{tool_calls}", tool_calls_label.as_str()),
                ],
                Some("The configured iteration budget was reached after tool work.".to_string()),
                Some(turns_used),
            )
            .await?;
            self.push_oxloop_event(
                request.session_id,
                OxLoopEvent::new(
                    "oxloop.budget.reconcile",
                    Some(turns_used),
                    "Iteration budget reached; requesting a final tool-free reconciliation",
                )
                .with_payload(serde_json::json!({
                    "turns_used": turns_used,
                    "turn_cap": turn_cap,
                    "tool_calls_executed": tool_calls_executed,
                })),
            )
            .await;
            if let Ok(reconciled) = turn_source
                .fetch_turn(llm_messages, &[], ToolChoice::Auto)
                .await
            {
                // The reconciliation request is a real provider turn even if
                // it does not yield an accepted final answer.
                trajectory.add_usage(&reconciled.usage, reconciled.reasoning_content.as_deref());
                let component_total_tokens = reconciled
                    .usage
                    .prompt_tokens
                    .saturating_add(reconciled.usage.completion_tokens);
                self.push_oxloop_event(
                    request.session_id,
                    OxLoopEvent::new(
                        "oxloop.usage.captured",
                        Some(budget.used_turns()),
                        "Captured provider usage for the reconciliation turn (tool-free \
                         request; prompt_tokens excludes the run's tool schemas, so the \
                         drop vs the previous turn is the tool-surface section)",
                    )
                    .with_payload(serde_json::json!({
                        "estimated_cost_usd": self.usage_estimated_cost(&reconciled.usage),
                        "prompt_tokens": reconciled.usage.prompt_tokens,
                        "completion_tokens": reconciled.usage.completion_tokens,
                        "total_tokens": reconciled.usage.total_tokens,
                        "component_total_tokens": component_total_tokens,
                        "total_matches_components": reconciled.usage.total_tokens == component_total_tokens,
                        "total_tokens_source": reconciled.usage.total_tokens_source.as_str(),
                        "reasoning_tokens": reconciled.usage.reasoning_tokens,
                        "visible_reasoning_tokens_estimate": estimate_visible_reasoning_tokens(reconciled.reasoning_content.as_deref()),
                        "provider_attempts": reconciled.usage.provider_attempts,
                        "provider_retry_count": reconciled.usage.provider_attempts.map(|attempts| attempts.saturating_sub(1)),
                        "cached_input_tokens": reconciled.usage.cached_input_tokens,
                        "cache_write_tokens": reconciled.usage.cache_write_tokens,
                        "cache_miss_tokens": reconciled.usage.cache_miss_tokens,
                        "cache_hit_rate": reconciled.usage.cache_hit_rate(),
                        "raw_usage": reconciled.usage.raw_usage.clone(),
                        // The stream windows, like the ordinary turn's frame
                        // carries: the durable run-cost line folds the usage
                        // frames, and a frame without its windows cannot
                        // join the rate's cohort — the persisted line would
                        // report a different speed than the live one.
                        "stream_open_ms": reconciled.stream_timing.open_ms,
                        "first_token_ms": reconciled.stream_timing.first_token_ms,
                        "stream_decode_ms": reconciled.stream_timing.decode_ms,
                        "reasoning_decode_ms": reconciled.stream_timing.reasoning_decode_ms,
                        "content_decode_ms": reconciled.stream_timing.content_decode_ms,
                        "tools_count": 0,
                    })),
                )
                .await;
                // The typed mirror for the live transcript — without it the
                // desktop's run-cost line undercounts a turn-capped run while
                // showing no partial-pricing marker.
                emitter.emit(AgentActivity::UsageCaptured {
                    prompt_tokens: reconciled.usage.prompt_tokens,
                    completion_tokens: reconciled.usage.completion_tokens,
                    total_tokens: reconciled.usage.total_tokens,
                    reasoning_tokens: reconciled.usage.reasoning_tokens,
                    visible_reasoning_tokens_estimate: estimate_visible_reasoning_tokens(
                        reconciled.reasoning_content.as_deref(),
                    ),
                    provider_retry_count: reconciled
                        .usage
                        .provider_attempts
                        .map(|attempts| attempts.saturating_sub(1)),
                    cached_input_tokens: reconciled.usage.cached_input_tokens,
                    cache_write_tokens: reconciled.usage.cache_write_tokens,
                    cache_miss_tokens: reconciled.usage.cache_miss_tokens,
                    cache_hit_rate: reconciled.usage.cache_hit_rate(),
                    estimated_cost_usd: self.usage_estimated_cost(&reconciled.usage),
                    stream_open_ms: reconciled.stream_timing.open_ms,
                    first_token_ms: reconciled.stream_timing.first_token_ms,
                    stream_decode_ms: reconciled.stream_timing.decode_ms,
                    reasoning_decode_ms: reconciled.stream_timing.reasoning_decode_ms,
                    content_decode_ms: reconciled.stream_timing.content_decode_ms,
                    total_tokens_source: Some(
                        reconciled.usage.total_tokens_source.as_str().to_string(),
                    ),
                });
                if reconciled.tool_calls.is_empty() && !reconciled.content.trim().is_empty() {
                    let content = reconciled.content;
                    let finish_reason = reconciled.finish_reason;
                    let reasoning_content = reconciled.reasoning_content;
                    let reasoning_ms = reconciled.reasoning_ms;
                    let started_at = Utc::now();
                    let iteration = budget.used_turns();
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
                        prompt_tokens: reconciled.usage.prompt_tokens,
                        completion_tokens: reconciled.usage.completion_tokens,
                        total_tokens: reconciled.usage.total_tokens,
                        reasoning_tokens: reconciled.usage.reasoning_tokens,
                        reasoning_tokens_estimate: estimate_visible_reasoning_tokens(
                            reasoning_content.as_deref(),
                        ),
                        usage_source: reconciled.usage.total_tokens_source.as_str().to_string(),
                        provider_attempts: reconciled.usage.provider_attempts,
                        raw_usage: reconciled.usage.raw_usage.clone(),
                        stream_open_ms: reconciled.stream_timing.open_ms,
                        first_token_ms: reconciled.stream_timing.first_token_ms,
                        stream_decode_ms: reconciled.stream_timing.decode_ms,
                        reasoning_decode_ms: reconciled.stream_timing.reasoning_decode_ms,
                        content_decode_ms: reconciled.stream_timing.content_decode_ms,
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
                            "oxloop.response.reconciled",
                            Some(iteration),
                            "Model returned a final report after the iteration budget",
                        )
                        .with_payload(serde_json::json!({
                            "prompt_tokens": final_step.prompt_tokens,
                            "tools_count": 0,
                        })),
                    )
                    .await;
                    trajectory.steps.push(final_step);
                    self.memory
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
                        .await;
                    *final_response = AgentResponse {
                        content: content.clone(),
                        tool_calls: None,
                        tokens_used: Some(reconciled.usage.total_tokens),
                        reasoning_content: reasoning_content.clone(),
                        files_changed: None,
                        commits: None,
                        budget_unverified_suites: None,
                    };
                    trajectory.status = RunStatus::MaxIterations.as_str().to_string();
                    trajectory.final_response = Some(content.clone());
                    trajectory.final_reasoning = reasoning_content.clone();
                    trajectory.finished_at = Some(Utc::now());
                    emitter.emit(AgentActivity::RunCompleted {
                        status: RunStatus::MaxIterations.as_str().to_string(),
                        content,
                        reasoning: reasoning_content,
                        error: Some("Iteration limit reached".to_string()),
                    });
                    self.finish_oxloop_run(request.session_id, RunStatus::MaxIterations)
                        .await;
                }
            }
        }

        if trajectory.finished_at.is_none() {
            *final_response = AgentResponse {
                content:
                    "I stopped after reaching the iteration limit. I need a different approach or a narrower request."
                        .to_string(),
                tool_calls: None,
                tokens_used: None,
                reasoning_content: None,
                files_changed: None,
                commits: None,
                budget_unverified_suites: None,
            };
            self.memory
                .append_message(
                    request.session_id,
                    Message::assistant(final_response.content.clone()),
                )
                .await;
            trajectory.status = RunStatus::MaxIterations.as_str().to_string();
            trajectory.final_response = Some(final_response.content.clone());
            trajectory.final_reasoning = final_response.reasoning_content.clone();
            trajectory.finished_at = Some(Utc::now());
            emitter.emit(AgentActivity::RunCompleted {
                status: RunStatus::MaxIterations.as_str().to_string(),
                content: final_response.content.clone(),
                reasoning: None,
                error: Some("Iteration limit reached".to_string()),
            });
            self.finish_oxloop_run(request.session_id, RunStatus::MaxIterations)
                .await;
        }

        self.persist_agent_run_audit(trajectory, AuditPersistMode::Terminal)
            .await;
        self.cancellations.write().await.remove(request.session_id);
        // Budget-death diagnostic: a run that died at the
        // iteration budget with source edits while the workspace owns test
        // suites no executed command ran has likely left a broken tree — the
        // F23 shape with the budget gone before any final-answer hold could
        // fire. The terminal summary names the unrun suites so "the tree is
        // unverified" is data, not something the operator discovers by
        // playing the game. Fired before the run clears so the event
        // persists.
        {
            let ended_at_budget = trajectory.status == RunStatus::MaxIterations.as_str();
            let evidence = verification_evidence(
                &self.session_workspace(request.session_id).await,
                files_touched,
                exec_commands,
            );
            if ended_at_budget
                && evidence.source_edited
                && self.config.agent.loop_config.verification_nudge
                && !evidence.known_suites.is_empty()
                && !evidence.testish_executed
            {
                let mut known_suites = evidence.known_suites;
                known_suites.truncate(3);
                final_response.budget_unverified_suites = Some(known_suites.clone());
                self.push_oxloop_event(
                    request.session_id,
                    OxLoopEvent::new(
                        "oxloop.budget.unverified_edits",
                        None,
                        format!(
                            "Run hit the iteration budget with source edits and never \
                             ran: {}",
                            known_suites.join(", ")
                        ),
                    )
                    .with_payload(serde_json::json!({
                        "unverified_suites": known_suites,
                    })),
                )
                .await;
            }
        }
        Ok(())
    }
}

/// The per-iteration preparation phase's outcome: the loop ends, skips to
/// the next iteration, or hands the orchestrator the wire surface for the
/// fetch. The surface rides as an `Arc` slice: under `stable_tool_surface`
/// (and the default-unrestricted path) the per-iteration "clone" is a
/// refcount bump on the run-start surface — each schema carries a full
/// JSON-Schema `parameters` value, and deep-copying the set ran every turn.
pub(crate) enum PreparedIteration {
    /// A cancellation was observed at the boundary and the run is already
    /// finalized — the orchestrator breaks.
    Cancelled,
    /// Cancelled while paused: the pause gate defers to the next pass's
    /// cancellation check — the orchestrator continues the loop.
    Skipped,
    Ready {
        request_tool_schemas: std::sync::Arc<[ToolSchema]>,
        request_allowed_tool_names: HashSet<String>,
        requested_tool_choice: ToolChoice,
    },
}

/// The mutable state the preparation phase reads or moves. Built fresh
/// each iteration; the borrows end when the phase returns.
pub(crate) struct IterationContext<'a> {
    pub(crate) request: &'a PromptRunRequest<'a>,
    pub(crate) iteration: usize,
    pub(crate) llm_messages: &'a mut Vec<ChatMessage>,
    pub(crate) holds: &'a mut HoldState,
    pub(crate) trajectory: &'a mut TrajectoryRecord,
    pub(crate) final_response: &'a mut AgentResponse,
    pub(crate) emitter: &'a crate::activity::ActivityEmitter,
    pub(crate) cancellation: &'a Arc<AtomicBool>,
    pub(crate) initial_tool_schemas: &'a std::sync::Arc<[ToolSchema]>,
    pub(crate) allowed_tool_names: &'a HashSet<String>,
    /// Snapshot of the loop's plan-mode flag as of this iteration's start
    /// (the plan-approval gate flips it later in the same iteration).
    pub(crate) plan_mode: bool,
    pub(crate) start_telemetry: &'a OxLoopTelemetry,
    pub(crate) tool_surface_tokens: usize,
    pub(crate) previous_prefix: &'a mut Option<prefix_fingerprint::PrefixFingerprint>,
    pub(crate) inspection_nudge_after: usize,
    /// Re-presented-evidence cadence: the repeat signal's own ladder input
    /// (the streak signal uses [`Self::inspection_nudge_after`]).
    pub(crate) inspection_repeat_nudge_after: usize,
    pub(crate) inspection_max_turns: Option<usize>,
    /// The run's resolved posture — the tier map's input.
    pub(crate) posture: config::Posture,
    /// The run's resolved session overrides — the mid-run auto-compaction's
    /// warm replay must reproduce the same override-derived request sections
    /// the run-start build injected (the one-struct rule the run-start
    /// compaction site follows).
    pub(crate) loop_overrides: &'a SessionOverrides,
    /// The original user message and the run-start stable brief, threaded so
    /// the mid-run auto-compaction's prompt rebuild shifts only the
    /// summarized history — never the pre-history sections or the user
    /// turn's framing. Same pair the overflow-recovery and `compact_context`
    /// rebuild sites carry.
    pub(crate) original_user_message: Option<ChatMessage>,
    pub(crate) frozen_stable_brief: Option<&'a str>,
    /// The run-start prompt's named slices and its priced report. The
    /// per-iteration live frame prices the conversation against them, so the
    /// meter and the prompt on the wire share one basis (`Agent::price_prompt`).
    pub(crate) prompt_slices: &'a crate::types::PromptSlices,
    pub(crate) run_start_usage: &'a ContextUsageReport,
}

impl Agent {
    /// Prepare one iteration: re-emit the pressure meter, inject the
    /// wind-down / planning / action-phase nudges, honor cancellation and
    /// the operator pause, select the wire surface (stable vs plan-mode vs
    /// action-phase), and fingerprint the outgoing request prefix. The
    /// wire `tool_choice` is always Auto here — the
    /// `required_for_workspace_tasks` contract is enforced by the
    /// tool-required hold, never by constraining the provider's hand.
    pub(crate) async fn prepare_iteration(
        &self,
        ctx: &mut IterationContext<'_>,
    ) -> PreparedIteration {
        let iteration = ctx.iteration;
        self.update_oxloop_run(ctx.request.session_id, |run| {
            run.current_iteration = Some(iteration);
            run.holds = ctx.holds.clone();
        })
        .await;
        self.push_oxloop_event(
            ctx.request.session_id,
            OxLoopEvent::new(
                "oxloop.iteration.started",
                Some(iteration),
                "Starting model call",
            ),
        )
        .await;
        self.apply_context_pressure(ctx).await;
        // Proactive planning nudge — fires once per run, only when the run
        // has no todos yet, a plan tool is on the wire, and one of two arms
        // holds. The objective arm fires on the first iteration of an
        // objective-carrying session: externalize the plan before diving in.
        // The work arm fires once a run without an objective has burned real
        // tool work past the first advisory rung — the non-goal shape the
        // objective arm cannot see. Both push the model to externalize its
        // plan early so progress survives later context compaction.
        if !ctx.holds.planning_nudge_emitted
            && (iteration == 0 || iteration >= PLANNING_NUDGE_WORK_ITERATION)
            && ctx.allowed_tool_names.iter().any(|n| is_plan_tool(n))
            && config::Posture::pin_over_posture(
                self.config.agent.loop_config.planning_nudge,
                GateTier::Balanced.arms_at(ctx.posture),
            )
        {
            let memory = self.memory.as_ref();
            // One read serves both arms — has_todos and the objective check
            // inspect the same metadata row.
            let meta = memory.get_session_metadata(ctx.request.session_id).await;
            let has_todos = meta
                .as_ref()
                .is_some_and(|m| !shared::types::session_todos(m).is_empty());
            let objective_arm = iteration == 0
                && meta
                    .as_ref()
                    .is_some_and(|m| shared::types::session_objective(m).is_some());
            // The work arm wants "real work with no plan" — but a run whose
            // thrash tripwires have already fired is STRUGGLING, not
            // planning-averse; heaping a planning nudge on top of the
            // corrective one is pressure, not help (F-DP-42).
            let thrash_chain_active = ctx.holds.repeated_tool_failure_nudges > 0
                || ctx.holds.repeated_tool_success_nudges > 0
                || ctx.holds.inspection.nudge_count > 0;
            let work_arm = iteration >= PLANNING_NUDGE_WORK_ITERATION
                && !thrash_chain_active
                && ctx
                    .trajectory
                    .steps
                    .iter()
                    .map(|step| step.tool_calls.len())
                    .sum::<usize>()
                    >= PLANNING_NUDGE_MIN_TOOL_CALLS;
            if !has_todos && (objective_arm || work_arm) {
                ctx.holds.planning_nudge_emitted = true;
                let prompt = if objective_arm {
                    crate::prompts::PLANNING_NUDGE
                } else {
                    crate::prompts::PLANNING_NUDGE_MIDRUN
                };
                ctx.llm_messages.push(ChatMessage::text("system", prompt));
            }
        }
        if ctx.cancellation.load(Ordering::SeqCst)
            || ctx
                .request
                .bindings
                .as_ref()
                .is_some_and(|bindings| bindings.cancellation.is_cancelled())
        {
            self.finalize_cancelled_run(
                ctx.request,
                ctx.trajectory,
                ctx.final_response,
                ctx.emitter,
                "Run cancelled before the next model call".to_string(),
            )
            .await;
            return PreparedIteration::Cancelled;
        }

        // Operator pause (Command Center): hold the run between iterations
        // until the operator resumes it. The in-flight model call always
        // completes first — the gate sits at the iteration boundary and
        // returns immediately when the run isn't paused. The wait aborts
        // on the binding's cancellation token, so an operator cancel while
        // paused defers to the cancellation check at the top of the next
        // pass, which finalizes the run as cancelled.
        if let Some(bindings) = ctx.request.bindings.as_ref() {
            if let Some(pause) = &bindings.pause {
                pause.wait_until_resumed(&bindings.cancellation).await;
                if ctx.cancellation.load(Ordering::SeqCst) || bindings.cancellation.is_cancelled() {
                    return PreparedIteration::Skipped;
                }
            }
        }

        let iteration_tool_count: usize = ctx
            .trajectory
            .steps
            .iter()
            .map(|s| s.tool_calls.len())
            .sum();
        debug!(
            iteration = iteration,
            tools_used = iteration_tool_count,
            "Agent iteration"
        );

        let inspection_budget_exhausted = ctx.holds.inspection.budget_exhausted(
            ctx.inspection_max_turns,
            ctx.inspection_nudge_after,
            ctx.inspection_repeat_nudge_after,
        );
        // The inspection action-phase strips read-only tools after
        // repeated unproductive investigation — a late-run guard.
        if inspection_budget_exhausted {
            ctx.holds.inspection.action_phase_active = true;
        }
        let request_tool_schemas: std::sync::Arc<[ToolSchema]> =
            if self.config.agent.loop_config.stable_tool_surface {
                // Prefix-cache stability: the wire
                // `tools` array is frozen to the run-start surface for the whole
                // run. Plan mode, the phase gate, and the inspection action-phase
                // keep their execute-time read-only rejections (see
                // `execute_tool_calls_ordered`), but do not mutate the
                // serialized `tools` field — every mid-run flip would invalidate
                // the provider's prefix cache from the tools section onward. The
                // model may *see* the full surface while gated; it cannot *use*
                // mutating tools.
                std::sync::Arc::clone(ctx.initial_tool_schemas)
            } else if ctx.plan_mode {
                // Plan mode: the investigation surface plus sandboxed read-only
                // shell (`process_exec`) and `question`. File-mutation tools stay
                // hidden — they are never useful before the plan is approved.
                // Takes precedence over the inspection action-phase filter —
                // plan mode is itself a restricted phase.
                std::sync::Arc::from(self.plan_mode_tool_schemas(ctx.initial_tool_schemas))
            } else if ctx.holds.inspection.action_phase_active
                && config::Posture::pin_over_posture(
                    self.config.agent.loop_config.inspection_guard,
                    GateTier::Handholding.arms_at(ctx.posture),
                )
            {
                std::sync::Arc::from(self.action_phase_tool_schemas(ctx.initial_tool_schemas))
            } else {
                std::sync::Arc::clone(ctx.initial_tool_schemas)
            };
        let request_allowed_tool_names = request_tool_schemas
            .iter()
            .map(|tool| tool.name.clone())
            .collect::<HashSet<_>>();
        if ctx.holds.inspection.action_phase_active
            && !ctx.holds.inspection.action_phase_nudge_emitted
            && config::Posture::pin_over_posture(
                self.config.agent.loop_config.inspection_guard,
                GateTier::Balanced.arms_at(ctx.posture),
            )
        {
            ctx.holds.inspection.action_phase_nudge_emitted = true;
            ctx.llm_messages.push(ChatMessage::text(
                "system",
                crate::prompts::INSPECTION_BLOCKED_NUDGE,
            ));
            self.push_oxloop_event(
                ctx.request.session_id,
                OxLoopEvent::new(
                    "oxloop.inspection.action_phase",
                    Some(iteration),
                    "Switching from inspection to an enforced action phase",
                ),
            )
            .await;
        }
        // Fingerprint the outgoing request against the previous iteration.
        // Pure appends (history growth) keep the provider's cached prefix
        // and stay silent; anything else — a rewritten system message, a
        // tools flip, an in-place history edit, a shrink (compaction) —
        // emits exactly one attributable event.
        {
            let fingerprint =
                prefix_fingerprint::PrefixFingerprint::of(ctx.llm_messages, &request_tool_schemas);
            if ctx.previous_prefix.is_none() {
                let current_start = prefix_fingerprint::PrefixStart::of(&fingerprint);
                // Cross-run attribution: the within-run diff starts blind
                // on every run, so a prompt that reshaped or SHRANK
                // between runs was invisible — the flappy-synthwave
                // postmortem found a 32,946 → 26,801 opening-prompt
                // regression across three runs with no event naming it.
                // The previous run's durable `oxloop.prefix.start` payload
                // is the comparison point: identical opening id with a
                // grown history stays silent; anything else emits one
                // attributable `oxloop.prefix.cross_run`. Best-effort: a
                // read failure or a pre-fingerprint payload (older
                // binary's event) just skips the check.
                match self
                    .memory
                    .latest_session_event_by_name(
                        ctx.request.session_id,
                        "oxloop.prefix.start",
                        ctx.request
                            .bindings
                            .as_ref()
                            .map(|bindings| bindings.run_id.as_str())
                            .unwrap_or(""),
                    )
                    .await
                {
                    Ok(Some(previous_event)) => {
                        if let Some(previous_start) =
                            prefix_fingerprint::PrefixStart::from_payload(&previous_event.payload)
                        {
                            if let Some(drift) =
                                prefix_fingerprint::cross_run_drift(previous_start, current_start)
                            {
                                let kind = match &drift {
                                    prefix_fingerprint::CrossRunDrift::OpeningMoved { .. } => {
                                        "opening_moved"
                                    }
                                    prefix_fingerprint::CrossRunDrift::HistoryShrunk { .. } => {
                                        "history_shrunk"
                                    }
                                };
                                let payload = match &drift {
                                    prefix_fingerprint::CrossRunDrift::OpeningMoved { moved } => {
                                        serde_json::json!({
                                            "kind": "opening_moved",
                                            "moved": moved,
                                            "previous_prefix_id": previous_start.prefix_id,
                                            "prefix_id": current_start.prefix_id,
                                            "previous_message_count": previous_start.message_count,
                                            "message_count": current_start.message_count,
                                            "note": prefix_fingerprint::OPENING_MOVED_NOTE,
                                        })
                                    }
                                    prefix_fingerprint::CrossRunDrift::HistoryShrunk {
                                        from,
                                        to,
                                    } => {
                                        serde_json::json!({
                                            "kind": "history_shrunk",
                                            "from": from,
                                            "to": to,
                                            "previous_prefix_id": previous_start.prefix_id,
                                            "prefix_id": current_start.prefix_id,
                                            "note": "opening history is smaller than the previous run's; expected after operator compaction, otherwise history was shed",
                                        })
                                    }
                                };
                                self.push_oxloop_event(
                                    ctx.request.session_id,
                                    OxLoopEvent::new(
                                        "oxloop.prefix.cross_run",
                                        Some(iteration),
                                        format!("Cross-run prefix drift: {kind}"),
                                    )
                                    .with_payload(payload),
                                )
                                .await;
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        warn!(error = %error, "cross-run prefix check skipped");
                    }
                }
                // Run-start fingerprint (benches_ watch, cache economics):
                // one durable line naming this run's opening prefix. A
                // cold miss on the first calls, with a prefix id equal to a
                // previous run's, is provider-side cache loss (restart /
                // eviction), not prefix churn — the within-run diff cannot
                // see it.
                self.push_oxloop_event(
                    ctx.request.session_id,
                    OxLoopEvent::new(
                        "oxloop.prefix.start",
                        Some(iteration),
                        "Run-start request prefix fingerprinted".to_string(),
                    )
                    .with_payload(current_start.to_payload()),
                )
                .await;
            }
            if let Some(previous) = &*ctx.previous_prefix {
                if let Some(change) = fingerprint.diff(previous) {
                    let (section, payload) = match &change {
                        prefix_fingerprint::PrefixChange::System => {
                            ("system", serde_json::json!({ "section": "system" }))
                        }
                        prefix_fingerprint::PrefixChange::Tools => {
                            ("tools", serde_json::json!({ "section": "tools" }))
                        }
                        prefix_fingerprint::PrefixChange::MessageEdited { index } => (
                            "history",
                            serde_json::json!({
                                "section": "history",
                                "changed_at_index": index,
                                "message_count": fingerprint.messages_len(),
                                "previous_count": previous.messages_len(),
                            }),
                        ),
                        prefix_fingerprint::PrefixChange::HistoryShrunk { from, to } => (
                            "history_shrunk",
                            serde_json::json!({
                                "section": "history_shrunk",
                                "from": from,
                                "to": to,
                                "note": "expected after compaction/overflow rebuild; re-bills the prefix",
                            }),
                        ),
                    };
                    self.push_oxloop_event(
                        ctx.request.session_id,
                        OxLoopEvent::new(
                            "oxloop.prefix.changed",
                            Some(iteration),
                            format!("Request prefix changed: {section} section moved"),
                        )
                        .with_payload(payload),
                    )
                    .await;
                }
            }
            *ctx.previous_prefix = Some(fingerprint);
        }
        // Publish the prompt this iteration is about to send. The meter and
        // `GET /context` read this frame while the run is live, instead of
        // re-deriving a prompt the run is not sending.
        self.publish_live_prompt(
            ctx.request.session_id,
            ctx.run_start_usage,
            ctx.prompt_slices,
            ctx.initial_tool_schemas,
            ctx.tool_surface_tokens,
            ctx.llm_messages.as_slice(),
        )
        .await;

        PreparedIteration::Ready {
            request_tool_schemas,
            request_allowed_tool_names,
            requested_tool_choice: ToolChoice::Auto,
        }
    }
    /// Re-emit the context-pressure snapshot and apply the mid-run relief
    /// tiers it decides: the meter frame, the advisory nudge band, and the
    /// forced/critical compaction that rebuilds the prompt. Split out of
    /// `prepare_iteration`, which had become the crate's largest method; the
    /// block is self-contained apart from the context it mutates.
    async fn apply_context_pressure(&self, ctx: &mut IterationContext<'_>) {
        let iteration = ctx.iteration;
        // Re-emit the context-pressure snapshot so the UI meter tracks
        // growth as tool results accumulate across iterations. The
        // heuristic message-surface estimate (no LLM call) is re-based on
        // the last provider usage report when one exists; the emitter is a
        // no-op when no sink is attached. In `BodyAfterPrefix` scope the pressure compares the
        // marginal body (estimate minus the provider's cached prefix)
        // against the budget — the cost that actually grows per turn —
        // while the reported `estimated_tokens` stays the raw total.
        {
            // Messages + the run's tool-surface constant — the same basis
            // as the run-start frame and GET /context (see the capture
            // above). The projection anchor samples the same basis, so the
            // constant cancels there and the provider-anchored meter still
            // tracks the real tokenizer.
            let mut heuristic_tokens = crate::context::estimate_message_surface(ctx.llm_messages)
                + ctx.tool_surface_tokens;
            let mut est_tokens = self
                .projected_surface_tokens(ctx.request.session_id, heuristic_tokens)
                .await
                .unwrap_or(heuristic_tokens);

            // Mid-run relief at the iteration boundary, two deterministic
            // tiers with the nudge band between them:
            // - FORCED (below): past `budget × compaction_force_ratio`
            //   (default 90%) the compact+rebuild runs without waiting for
            //   the model — the wrap-up nudges stay advisory, and models
            //   that ignore them otherwise ride from the budget band to the
            //   wall with per-call prompts far past the budget.
            // - WALL (below): a projected total past the effective window
            //   means the NEXT request cannot fit — sending it only bills a
            //   provider 400 (overflow recovery then sheds AFTER the failed
            //   call, and its per-run budget can be spent by earlier
            //   crossings).
            // Both run the same compact+rebuild pair the run-start path
            // uses, each bounded per run so a retained window that alone
            // overflows the model cannot compact every iteration.
            let effective_window = shared::compaction::effective_window_tokens(
                ctx.start_telemetry.context_window_tokens,
                self.config.agent.loop_config.fallback_buffer_tokens,
            );
            // The compaction trigger sits a reserve inside the effective
            // window: a wall-adjacent trigger asks the prune/summarize tiers
            // to work with no room to work — the summarizer's own call must
            // fit the window it is shedding. `compaction_reserve_tokens = 0`
            // restores the at-the-wall trigger.
            let compaction_trigger = shared::compaction::compaction_trigger_tokens(
                effective_window,
                self.config.agent.loop_config.compaction_reserve_tokens,
            );
            // Tier 1 — micro-compact: past `trigger × ratio`, persist the
            // prune marker (old tool rows render as stubs on every later
            // compile) and rebuild. The balloon a thousand-small-calls run
            // produces is row COUNT × cap — not row width — so only the stub
            // sheds it; and one application self-sustains through the
            // marker, so this tier carries no per-run counter. Deterministic
            // and LLM-free: it cannot fail the way a summarizer call can.
            let micro_trigger = shared::compaction::microcompact_trigger_tokens(
                compaction_trigger,
                self.config.agent.loop_config.microcompact_ratio,
            );
            if est_tokens > micro_trigger
                && self.config.agent.loop_config.microcompact_ratio > 0.0
                && ctx.loop_overrides.compaction_pruned_cap.is_none()
                && self
                    .memory
                    .history_length(ctx.request.session_id)
                    .await
                    .saturating_sub(self.config.agent.loop_config.protect_last_n)
                    > 0
            {
                let micro_before = est_tokens;
                let view_cap = crate::runner::history_prune_cap(ctx.loop_overrides)
                    .min(crate::runner::PRUNE_COMPACT_CAP);
                if let Err(error) = self
                    .memory
                    .update_session_metadata(ctx.request.session_id, |meta| {
                        shared::types::apply_compaction_pruned_cap(meta, Some(view_cap));
                    })
                    .await
                {
                    warn!(
                        error = %error,
                        session = %ctx.request.session_id,
                        "micro-compact prune marker persist failed; continuing with the current prompt"
                    );
                }
                match self
                    .rebuild_prompt_after_compaction(
                        ctx.request,
                        ctx.original_user_message.clone(),
                        ctx.frozen_stable_brief,
                    )
                    .await
                {
                    Ok(rebuilt) => {
                        *ctx.llm_messages = rebuilt.llm_messages;
                        ctx.tool_surface_tokens = rebuilt.usage.tool_schemas.estimated_tokens;
                        heuristic_tokens =
                            crate::context::estimate_message_surface(ctx.llm_messages)
                                + ctx.tool_surface_tokens;
                        est_tokens = self
                            .projected_surface_tokens(ctx.request.session_id, heuristic_tokens)
                            .await
                            .unwrap_or(heuristic_tokens);
                    }
                    Err(error) => {
                        warn!(
                            error = %error,
                            session = %ctx.request.session_id,
                            "micro-compact prompt rebuild failed; continuing with the current prompt"
                        );
                    }
                }
                self.update_oxloop_run(ctx.request.session_id, |run| {
                    run.compacted = true;
                })
                .await;
                self.push_oxloop_event(
                    ctx.request.session_id,
                    OxLoopEvent::new(
                        "oxloop.compaction.pruned",
                        Some(iteration),
                        format!(
                            "Mid-run micro-compact: projected total {micro_before} tokens \
                             crossed the micro-compact trigger ({micro_trigger}); tool rows \
                             beyond the newest {} now render as stubs",
                            self.config.agent.loop_config.microcompact_keep_recent
                        ),
                    )
                    .with_payload(serde_json::json!({
                        "projected_tokens": micro_before,
                        "micro_trigger_tokens": micro_trigger,
                        "post_micro_projected_tokens": est_tokens,
                        "keep_recent_tool_rows": self.config.agent.loop_config.microcompact_keep_recent,
                        "view_cap": view_cap,
                    })),
                )
                .await;
            }
            // Tier 2 — forced compaction: past `budget × force_ratio` the
            // compact+rebuild runs deterministically at the boundary — the
            // wrap-up nudges stay advisory, and the loop does not wait for
            // the model to obey them. Same pair as the wall tier, its own
            // bound so the wall tier keeps its attempts for genuine wall
            // crossings.
            let forced_trigger = shared::compaction::compaction_force_trigger_tokens(
                ctx.start_telemetry.context_budget_tokens,
                self.config.agent.loop_config.compaction_force_ratio,
            );
            if self.config.agent.loop_config.compaction_force_ratio > 0.0
                && est_tokens > forced_trigger
                && ctx.holds.forced_compactions < MAX_FORCED_COMPACTIONS
                && ctx.holds.compaction_attempt_allowed()
            {
                let can_shed = self
                    .memory
                    .history_length(ctx.request.session_id)
                    .await
                    .saturating_sub(self.config.agent.loop_config.protect_last_n)
                    > 0;
                if can_shed {
                    ctx.holds.forced_compactions += 1;
                    let forced_total = est_tokens;
                    match self
                        .compact_session_context(
                            ctx.request.session_id,
                            memory::CompactionReason::AutoPressure,
                            ctx.loop_overrides,
                        )
                        .await
                    {
                        Ok(()) => {
                            match self
                                .rebuild_prompt_after_compaction(
                                    ctx.request,
                                    ctx.original_user_message.clone(),
                                    ctx.frozen_stable_brief,
                                )
                                .await
                            {
                                Ok(rebuilt) => {
                                    *ctx.llm_messages = rebuilt.llm_messages;
                                    ctx.tool_surface_tokens =
                                        rebuilt.usage.tool_schemas.estimated_tokens;
                                    // Re-price on the compacted surface so the
                                    // telemetry update, the pressure frame, and
                                    // the nudges below all quote the post-compaction
                                    // reality, not the crossing that triggered this.
                                    heuristic_tokens =
                                        crate::context::estimate_message_surface(ctx.llm_messages)
                                            + ctx.tool_surface_tokens;
                                    est_tokens = self
                                        .projected_surface_tokens(
                                            ctx.request.session_id,
                                            heuristic_tokens,
                                        )
                                        .await
                                        .unwrap_or(heuristic_tokens);
                                    // The desktop's "compressed history" toast and
                                    // this boundary's `compressed` flag key off the
                                    // run record.
                                    self.update_oxloop_run(ctx.request.session_id, |run| {
                                        run.compacted = true;
                                    })
                                    .await;
                                    // A landed cut + rebuild clears the
                                    // consecutive-failure streak: the gate reads
                                    // only current surface truth.
                                    ctx.holds.note_compaction_success();
                                }
                                Err(error) => {
                                    warn!(
                                        error = %error,
                                        session = %ctx.request.session_id,
                                        "forced mid-run compaction prompt rebuild failed; continuing with the current prompt"
                                    );
                                    if ctx.holds.note_compaction_failure() {
                                        self.push_oxloop_event(
                                            ctx.request.session_id,
                                            OxLoopEvent::new(
                                                "oxloop.compaction.stalled",
                                                Some(ctx.iteration),
                                                format!(
                                                    "Compaction failed \
                                                     {MAX_CONSECUTIVE_COMPACTION_FAILURES} \
                                                     times in a row; the boundary stops \
                                                     attempting until one lands — the run \
                                                     continues on the un-compacted prompt"
                                                ),
                                            )
                                            .with_payload(serde_json::json!({
                                                "streak": ctx.holds.compaction_failure_streak,
                                                "bound": MAX_CONSECUTIVE_COMPACTION_FAILURES,
                                                "tier": "forced",
                                                "stage": "rebuild",
                                            })),
                                        )
                                        .await;
                                    }
                                }
                            }
                            self.push_oxloop_event(
                                ctx.request.session_id,
                                OxLoopEvent::new(
                                    "oxloop.compaction.forced",
                                    Some(iteration),
                                    format!(
                                        "Forced mid-run compaction: projected total \
                                         {forced_total} tokens crossed the forced trigger \
                                         ({forced_trigger}; budget {}) — compacting \
                                         without waiting for the wrap-up nudge",
                                        ctx.start_telemetry.context_budget_tokens
                                    ),
                                )
                                .with_payload(serde_json::json!({
                                    "projected_tokens": forced_total,
                                    "forced_trigger_tokens": forced_trigger,
                                    "budget_tokens": ctx.start_telemetry.context_budget_tokens,
                                    "post_compaction_projected_tokens": est_tokens,
                                    "forced_compactions": ctx.holds.forced_compactions,
                                    // Cache accounting. A compaction replaces the
                                    // summarized prefix with a summary, so every
                                    // token from that point on re-bills at the miss
                                    // rate — `rekey_tokens` is what it costs,
                                    // `shed_tokens` what it saves. A compaction
                                    // whose re-key exceeds its shed moved context
                                    // for nothing, and the pair is what makes that
                                    // visible on the ledger instead of invisible.
                                    "shed_tokens": forced_total.saturating_sub(est_tokens),
                                    "rekey_tokens": est_tokens,
                                })),
                            )
                            .await;
                        }
                        Err(error) => {
                            warn!(
                                error = %error,
                                session = %ctx.request.session_id,
                                "forced mid-run compaction failed; continuing with the current prompt"
                            );
                            if ctx.holds.note_compaction_failure() {
                                self.push_oxloop_event(
                                    ctx.request.session_id,
                                    OxLoopEvent::new(
                                        "oxloop.compaction.stalled",
                                        Some(ctx.iteration),
                                        format!(
                                            "Compaction failed \
                                             {MAX_CONSECUTIVE_COMPACTION_FAILURES} times \
                                             in a row; the boundary stops attempting \
                                             until one lands — the run continues on the \
                                             un-compacted prompt"
                                        ),
                                    )
                                    .with_payload(
                                        serde_json::json!({
                                            "streak": ctx.holds.compaction_failure_streak,
                                            "bound": MAX_CONSECUTIVE_COMPACTION_FAILURES,
                                            "tier": "forced",
                                            "stage": "compact",
                                        }),
                                    ),
                                )
                                .await;
                            }
                        }
                    }
                }
            }
            if est_tokens > compaction_trigger
                && ctx.holds.midrun_compactions < MAX_MIDRUN_COMPACTIONS
                && ctx.holds.compaction_attempt_allowed()
            {
                let can_shed = self
                    .memory
                    .history_length(ctx.request.session_id)
                    .await
                    .saturating_sub(self.config.agent.loop_config.protect_last_n)
                    > 0;
                if can_shed {
                    ctx.holds.midrun_compactions += 1;
                    let overflow_total = est_tokens;
                    match self
                        .compact_session_context(
                            ctx.request.session_id,
                            memory::CompactionReason::AutoPressure,
                            ctx.loop_overrides,
                        )
                        .await
                    {
                        Ok(()) => {
                            match self
                                .rebuild_prompt_after_compaction(
                                    ctx.request,
                                    ctx.original_user_message.clone(),
                                    ctx.frozen_stable_brief,
                                )
                                .await
                            {
                                Ok(rebuilt) => {
                                    *ctx.llm_messages = rebuilt.llm_messages;
                                    ctx.tool_surface_tokens =
                                        rebuilt.usage.tool_schemas.estimated_tokens;
                                    // Re-price on the compacted surface so the
                                    // telemetry update, the pressure frame, and
                                    // the nudges below all quote the post-compaction
                                    // reality, not the overflow that triggered this.
                                    heuristic_tokens =
                                        crate::context::estimate_message_surface(ctx.llm_messages)
                                            + ctx.tool_surface_tokens;
                                    est_tokens = self
                                        .projected_surface_tokens(
                                            ctx.request.session_id,
                                            heuristic_tokens,
                                        )
                                        .await
                                        .unwrap_or(heuristic_tokens);
                                    // The desktop's "compressed history" toast and
                                    // this boundary's `compressed` flag key off the
                                    // run record.
                                    self.update_oxloop_run(ctx.request.session_id, |run| {
                                        run.compacted = true;
                                    })
                                    .await;
                                    // A landed cut + rebuild clears the
                                    // consecutive-failure streak: the gate reads
                                    // only current surface truth.
                                    ctx.holds.note_compaction_success();
                                }
                                Err(error) => {
                                    warn!(
                                        error = %error,
                                        session = %ctx.request.session_id,
                                        "mid-run auto-compaction prompt rebuild failed; continuing with the current prompt"
                                    );
                                    if ctx.holds.note_compaction_failure() {
                                        self.push_oxloop_event(
                                            ctx.request.session_id,
                                            OxLoopEvent::new(
                                                "oxloop.compaction.stalled",
                                                Some(ctx.iteration),
                                                format!(
                                                    "Compaction failed \
                                                     {MAX_CONSECUTIVE_COMPACTION_FAILURES} \
                                                     times in a row; the boundary stops \
                                                     attempting until one lands — the run \
                                                     continues on the un-compacted prompt"
                                                ),
                                            )
                                            .with_payload(serde_json::json!({
                                                "streak": ctx.holds.compaction_failure_streak,
                                                "bound": MAX_CONSECUTIVE_COMPACTION_FAILURES,
                                                "tier": "wall",
                                                "stage": "rebuild",
                                            })),
                                        )
                                        .await;
                                    }
                                }
                            }
                            self.push_oxloop_event(
                                ctx.request.session_id,
                                OxLoopEvent::new(
                                    "oxloop.compaction.auto",
                                    Some(iteration),
                                    format!(
                                        "Mid-run auto-compaction: projected total \
                                         {overflow_total} tokens exceeded the compaction \
                                         trigger ({compaction_trigger}; effective window \
                                         {effective_window})"
                                    ),
                                )
                                .with_payload(serde_json::json!({
                                    "projected_tokens": overflow_total,
                                    "effective_window_tokens": effective_window,
                                    "post_compaction_projected_tokens": est_tokens,
                                    "midrun_compactions": ctx.holds.midrun_compactions,
                                })),
                            )
                            .await;
                        }
                        Err(error) => {
                            warn!(
                                error = %error,
                                session = %ctx.request.session_id,
                                "mid-run auto-compaction failed; continuing with the current prompt"
                            );
                            if ctx.holds.note_compaction_failure() {
                                self.push_oxloop_event(
                                    ctx.request.session_id,
                                    OxLoopEvent::new(
                                        "oxloop.compaction.stalled",
                                        Some(ctx.iteration),
                                        format!(
                                            "Compaction failed \
                                             {MAX_CONSECUTIVE_COMPACTION_FAILURES} times \
                                             in a row; the boundary stops attempting \
                                             until one lands — the run continues on the \
                                             un-compacted prompt"
                                        ),
                                    )
                                    .with_payload(
                                        serde_json::json!({
                                            "streak": ctx.holds.compaction_failure_streak,
                                            "bound": MAX_CONSECUTIVE_COMPACTION_FAILURES,
                                            "tier": "wall",
                                            "stage": "compact",
                                        }),
                                    ),
                                )
                                .await;
                            }
                        }
                    }
                }
            }

            // Keep the live run telemetry honest for `get_context_remaining`
            // (its contract reads "as of the last iteration boundary" —
            // a start-of-run snapshot would go stale for the whole run).
            self.update_oxloop_run(ctx.request.session_id, |run| {
                run.telemetry.estimated_prompt_tokens = est_tokens;
            })
            .await;
            let budget = ctx.start_telemetry.context_budget_tokens;
            let baseline = self
                .cached_prefix_tokens
                .read()
                .await
                .get(ctx.request.session_id)
                .copied();
            let scope_tokens = crate::context::scope_tokens(
                est_tokens,
                baseline,
                self.config.agent.loop_config.token_limit_scope,
            );
            let pressure = scope_tokens as f32 / budget.max(1) as f32;
            // Read once for both frames below: the live meter frame
            // and the durable ledger event must agree on whether
            // THIS run has compacted.
            let run_compacted = self.run_compacted(ctx.request.session_id).await;
            ctx.emitter.emit(AgentActivity::ContextPressure {
                pressure,
                estimated_tokens: est_tokens,
                budget_tokens: budget,
                // Per-run, not session-lifetime: the desktop's "compressed
                // history" toast keys off this flag, and a session that
                // compacted once must not re-announce it at the start of
                // every later run (the toast's own latch is per-run).
                compressed: run_compacted,
                // The resolved per-model window (run-start telemetry), not
                // the global config default — the header ring divides by
                // this, and a 1M-window model must not read as if the
                // 262k config literal were its window.
                window_tokens: Some(ctx.start_telemetry.context_window_tokens),
            });
            // Durable history: persist the pressure event only when the LEVEL
            // crosses (green -> amber -> red) — the meter frame above stays
            // per-iteration for the live ring; the ledger stays a curve.
            let level = pressure_level(pressure);
            if ctx.trajectory.last_pressure_level != Some(level) {
                ctx.trajectory.last_pressure_level = Some(level);
                self.push_oxloop_event(
                    &ctx.trajectory.session_id,
                    OxLoopEvent::new(
                        "oxloop.context.pressure",
                        Some(ctx.iteration),
                        format!(
                            "context pressure {} ({:.0}%)",
                            pressure_level_name(level),
                            pressure * 100.0
                        ),
                    )
                    .with_payload(serde_json::json!({
                        "level": pressure_level_name(level),
                        "level_index": level,
                        "pressure": pressure,
                        "estimated_tokens": est_tokens,
                        "budget_tokens": budget,
                        "window_tokens": ctx.start_telemetry.context_window_tokens,
                        // Per-run, same as the live frame above: the
                        // durable event records what THIS run did, so
                        // a run that never compacted must not inherit
                        // an earlier run's compaction in the history.
                        "compressed": run_compacted,
                    })),
                )
                .await;
            }
            // Wind-down nudge (Win 3): let the model self-pace under context
            // pressure. The operator already sees the meter; this tells the
            // *model* so it can wrap up, avoid big reads, or record progress
            // via the `todo` tool instead of silently hitting the wall. One
            // nudge per tier (80% hint, 95% stop-now) — not every iteration,
            // templated with the live numbers so the model gets concrete
            // tokens, not a vague hint.
            if pressure >= PRESSURE_CRITICAL_FRACTION
                && ctx.holds.pressure_nudge_tier != Some(PressureNudgeTier::Critical)
            {
                ctx.holds.pressure_nudge_tier = Some(PressureNudgeTier::Critical);
                // The critical nudge's "remaining" is against the hard
                // window (configured minus fallback buffer) — the point
                // where the model truly cannot continue — regardless of
                // scope.
                let window = shared::compaction::effective_window_tokens(
                    ctx.start_telemetry.context_window_tokens,
                    self.config.agent.loop_config.fallback_buffer_tokens,
                );
                ctx.llm_messages.push(ChatMessage::text(
                    "system",
                    render_pressure_nudge(
                        crate::prompts::CONTEXT_CRITICAL,
                        &PressureNudgeNumbers {
                            estimated_tokens: est_tokens,
                            remaining_tokens: window.saturating_sub(est_tokens),
                            budget_tokens: budget,
                            window_tokens: ctx.start_telemetry.context_window_tokens,
                            elapsed_seconds: ctx
                                .holds
                                .run_started
                                .map(|started| started.elapsed().as_secs())
                                .unwrap_or(0),
                        },
                    ),
                ));
            } else if pressure >= PRESSURE_WARN_FRACTION && ctx.holds.pressure_nudge_tier.is_none()
            {
                ctx.holds.pressure_nudge_tier = Some(PressureNudgeTier::Warn);
                ctx.llm_messages.push(ChatMessage::text(
                    "system",
                    render_pressure_nudge(
                        crate::prompts::CONTEXT_WARN,
                        &PressureNudgeNumbers {
                            estimated_tokens: scope_tokens,
                            remaining_tokens: budget.saturating_sub(scope_tokens),
                            budget_tokens: budget,
                            window_tokens: ctx.start_telemetry.context_window_tokens,
                            elapsed_seconds: ctx
                                .holds
                                .run_started
                                .map(|started| started.elapsed().as_secs())
                                .unwrap_or(0),
                        },
                    ),
                ));
            }
        }
    }

    /// Account for the completed model turn before any recovery branch can
    /// `continue` or fail: record the provider-reported cached prefix and the
    /// usage anchor, add the turn's tokens to the durable run total, and emit
    /// the durable `oxloop.usage.captured` event. Empty responses,
    /// output-guard retries, and malformed tool-call responses consumed real
    /// provider tokens and must not disappear from the durable run total.
    pub(crate) async fn capture_turn_usage(
        &self,
        ctx: &mut TurnAccountingContext<'_>,
        response: &ModelTurn,
    ) {
        // Record the provider-reported cached prefix (dual-scope token
        // accounting): the next context
        // build subtracts it from the estimated history to get the marginal
        // body. Best-effort — a stale or absent baseline merely degrades
        // to `Total` scope for that build.
        if let Some(cached) = response.usage.cached_input_tokens {
            self.cached_prefix_tokens
                .write()
                .await
                .insert(ctx.request.session_id.clone(), cached as usize);
        }

        // Sample the usage anchor: the
        // provider's real prompt-token count for this request plus the
        // heuristic estimate of the same request's message surface. The
        // next pressure computation projects `reported + Δsurface`, which
        // tracks the real tokenizer instead of the chars/4 bias.
        if response.usage.prompt_tokens > 0 {
            // Same basis as the projection input (messages + the run's
            // tool-surface constant) so the constant cancels inside
            // `project()` instead of double-counting against the
            // provider-reported total (which already includes tools).
            let sampled_surface_tokens = crate::context::estimate_message_surface(ctx.llm_messages)
                + ctx.tool_surface_tokens;
            self.usage_projection.write().await.insert(
                ctx.request.session_id.clone(),
                UsageAnchor {
                    reported_prompt_tokens: response.usage.prompt_tokens,
                    sampled_surface_tokens,
                },
            );
        }

        ctx.trajectory
            .add_usage(&response.usage, response.reasoning_content.as_deref());
        let component_total_tokens = response
            .usage
            .prompt_tokens
            .saturating_add(response.usage.completion_tokens);
        self.push_oxloop_event(
            ctx.request.session_id,
            OxLoopEvent::new(
                "oxloop.usage.captured",
                Some(ctx.iteration),
                "Captured provider usage for this model turn",
            )
            .with_payload(serde_json::json!({
                "estimated_cost_usd": self.usage_estimated_cost(&response.usage),
                "prompt_tokens": response.usage.prompt_tokens,
                "completion_tokens": response.usage.completion_tokens,
                "total_tokens": response.usage.total_tokens,
                "component_total_tokens": component_total_tokens,
                "total_matches_components": response.usage.total_tokens == component_total_tokens,
                "total_tokens_source": response.usage.total_tokens_source.as_str(),
                "reasoning_tokens": response.usage.reasoning_tokens,
                "visible_reasoning_tokens_estimate": estimate_visible_reasoning_tokens(response.reasoning_content.as_deref()),
                "provider_attempts": response.usage.provider_attempts,
                "provider_retry_count": response.usage.provider_attempts.map(|attempts| attempts.saturating_sub(1)),
                "cached_input_tokens": response.usage.cached_input_tokens,
                "cache_write_tokens": response.usage.cache_write_tokens,
                // Cache-hit accounting (automatic prefix caching — DeepSeek
                // disk cache, OpenRouter/GLM nested `cached_tokens`):
                // miss and rate come from the parsed TokenUsage, whose
                // prompt total is wire-normalized,
                // so the ratio is meaningful — and ≤ 1 — on every
                // provider. Omitted (null) when the provider reports no
                // breakdown.
                "cache_miss_tokens": response.usage.cache_miss_tokens,
                "cache_hit_rate": response.usage.cache_hit_rate(),
                "raw_usage": response.usage.raw_usage.clone(),
                "stream_open_ms": response.stream_timing.open_ms,
                "first_token_ms": response.stream_timing.first_token_ms,
                "stream_decode_ms": response.stream_timing.decode_ms,
                "reasoning_decode_ms": response.stream_timing.reasoning_decode_ms,
                "content_decode_ms": response.stream_timing.content_decode_ms,
            })),
        )
        .await;
    }

    /// D2 visible retries: the retry loop in
    /// `llm-providers` already bounds its backoff and honors
    /// Retry-After — what was missing was the operator-facing fact.
    /// One durable event per retried call: attempts > 1 means the
    /// loop recovered from at least one transient failure (rate
    /// limit, network, 5xx) inside this call. Advisory mode — an
    /// observation, never a hold; the C6 fold renders it as the
    /// transcript's coalesced retry note.
    pub(crate) async fn note_provider_retries(
        &self,
        ctx: &TurnAccountingContext<'_>,
        response: &ModelTurn,
    ) {
        if let Some(attempts) = response.usage.provider_attempts {
            if attempts > 1 {
                let retries = attempts.saturating_sub(1);
                self.push_oxloop_event(
                    ctx.request.session_id,
                    OxLoopEvent::new(
                        "oxloop.llm.retry",
                        Some(ctx.iteration),
                        format!(
                            "The provider retried this call {retries} time(s) after \
                             transient failures — bounded backoff, Retry-After honored"
                        ),
                    )
                    .with_payload(serde_json::json!({
                        "mode": "advisory",
                        "attempts": attempts,
                        "provider_retry_count": retries,
                    })),
                )
                .await;
            }
        }
    }

    /// Request-size regression watch (see the declarations above):
    /// fire once when consecutive requests shed material prompt
    /// surface. Pure history appends only ever grow, so a drop is a
    /// rewrite/overlay/eviction the prefix fingerprint did not see.
    pub(crate) async fn watch_request_shrink(
        &self,
        ctx: &mut TurnAccountingContext<'_>,
        response: &ModelTurn,
    ) {
        if let Some(previous) = ctx.holds.previous_prompt_tokens {
            let current = response.usage.prompt_tokens;
            let off_cooldown = ctx.holds.last_request_shrunk_iteration.is_none_or(|last| {
                ctx.iteration.saturating_sub(last) >= REQUEST_SHRUNK_COOLDOWN_ITERATIONS
            });
            if current > 0
                && off_cooldown
                && previous.saturating_sub(current) > REQUEST_SHRUNK_MIN_DROP_TOKENS
                && (previous - current) * 100 / previous.max(1)
                    >= REQUEST_SHRUNK_MIN_FRACTION_PERCENT
            {
                ctx.holds.last_request_shrunk_iteration = Some(ctx.iteration);
                self.push_oxloop_event(
                    ctx.request.session_id,
                    OxLoopEvent::new(
                        "oxloop.request.shrunk",
                        Some(ctx.iteration),
                        format!(
                            "Request shed {} prompt tokens ({previous} -> {current}) \
                             between consecutive calls without a pure append",
                            previous - current
                        ),
                    )
                    .with_payload(serde_json::json!({
                        "previous_prompt_tokens": previous,
                        "prompt_tokens": current,
                    })),
                )
                .await;
            }
        }
        ctx.holds.previous_prompt_tokens = if response.usage.prompt_tokens > 0 {
            Some(response.usage.prompt_tokens)
        } else {
            ctx.holds.previous_prompt_tokens
        };
    }

    /// The typed mirror for the live transcript (the desktop's run-cost
    /// line). Transient — the durable line folds the same calls from the
    /// run's usage frames.
    pub(crate) fn emit_usage_mirror(&self, ctx: &TurnAccountingContext<'_>, response: &ModelTurn) {
        ctx.emitter.emit(AgentActivity::UsageCaptured {
            prompt_tokens: response.usage.prompt_tokens,
            completion_tokens: response.usage.completion_tokens,
            total_tokens: response.usage.total_tokens,
            reasoning_tokens: response.usage.reasoning_tokens,
            visible_reasoning_tokens_estimate: estimate_visible_reasoning_tokens(
                response.reasoning_content.as_deref(),
            ),
            provider_retry_count: response
                .usage
                .provider_attempts
                .map(|attempts| attempts.saturating_sub(1)),
            cached_input_tokens: response.usage.cached_input_tokens,
            cache_write_tokens: response.usage.cache_write_tokens,
            cache_miss_tokens: response.usage.cache_miss_tokens,
            cache_hit_rate: response.usage.cache_hit_rate(),
            estimated_cost_usd: self.usage_estimated_cost(&response.usage),
            stream_open_ms: response.stream_timing.open_ms,
            first_token_ms: response.stream_timing.first_token_ms,
            stream_decode_ms: response.stream_timing.decode_ms,
            reasoning_decode_ms: response.stream_timing.reasoning_decode_ms,
            content_decode_ms: response.stream_timing.content_decode_ms,
            total_tokens_source: Some(response.usage.total_tokens_source.as_str().to_string()),
        });
    }

    /// Degenerate-reasoning watch: a provider whose
    /// reasoning stream collapses into token salad keeps its tool calls
    /// sane while the run burns budget until the operator notices and
    /// cancels. The signature scan errs hard toward silence (29-stream
    /// Real corpus: fires only on the degenerate run) and is
    /// diagnostics-only — one durable event per run, never a hold:
    /// discarding a degenerate-reasoning turn would also discard its
    /// often-still-valid tool calls.
    pub(crate) async fn watch_reasoning_degeneration(
        &self,
        ctx: &mut TurnAccountingContext<'_>,
        response: &ModelTurn,
    ) {
        if self.config.agent.loop_config.reasoning_degeneration_watch
            && !ctx.holds.degenerate_reasoning_emitted
        {
            if let Some(reasoning) = response.reasoning_content.as_deref() {
                if let Some(signature) = reasoning_degeneration(reasoning) {
                    ctx.holds.degenerate_reasoning_emitted = true;
                    self.push_oxloop_event(
                        ctx.request.session_id,
                        OxLoopEvent::new(
                            "oxloop.reasoning.degenerate",
                            Some(ctx.iteration),
                            format!(
                                "Provider reasoning stream matches a degeneration \
                                 signature ({signature}); watch for garbled output \
                                 and cancel if it persists"
                            ),
                        )
                        .with_payload(serde_json::json!({ "signature": signature })),
                    )
                    .await;
                }
            }
        }
    }
}

/// Request-size regression watch: consecutive provider-reported prompt
/// totals, compared after each captured usage. Diagnostics-only;
/// compactions carry their own events. Re-fires after a cooldown so a
/// run with repeated sheds (history-window exclusions, provider
/// overlays) is attributable iteration by iteration.
const REQUEST_SHRUNK_COOLDOWN_ITERATIONS: usize = 10;
/// What counts as a "material" shed: at least this many tokens AND
/// this percentage of the previous request — small relative drift
/// on huge requests and tiny absolute blips on small ones are noise.
const REQUEST_SHRUNK_MIN_DROP_TOKENS: usize = 1_000;
const REQUEST_SHRUNK_MIN_FRACTION_PERCENT: usize = 10;

impl Agent {
    /// Drain this iteration's finished background jobs into the transcript as
    /// one bounded note each, then flush every footer the batch accumulated —
    /// all of them after the tool responses, never between them.
    pub(crate) async fn note_background_jobs(
        &self,
        ctx: &mut ToolBranchContext<'_>,
        mut deferred_footers: Vec<String>,
    ) {
        // Background-job completion notices: a finished job is evidence, not
        // a nudge. One bounded note per terminal job, delivered at this
        // boundary — mid-run here, and from the final-answer pipeline when a
        // prose-only answer would otherwise swallow it.
        for note in self
            .drain_process_job_notices(ctx.request.session_id, Some(ctx.iteration))
            .await
        {
            deferred_footers.push(note);
        }
        for footer in deferred_footers {
            ctx.llm_messages.push(ChatMessage::text("system", footer));
        }
    }

    /// A mutation the model re-issued after an identical earlier failure gets
    /// one state-verification reminder. The error it saw does not prove the
    /// earlier effect is absent.
    pub(crate) async fn watch_mutation_reissue(
        &self,
        ctx: &mut ToolBranchContext<'_>,
        mutation_reissues: &[(String, u64)],
    ) {
        // Failed-mutation re-issue watch (every posture — duplicate-execution
        // safety, not style): a mutation re-issued after an earlier identical
        // failure gets one state-verification reminder per fingerprint. The
        // error the model saw does not prove the earlier effect is absent;
        // verify, adjust, or report — never retry blind.
        for fingerprint in mutation_reissues {
            if ctx.holds.claim_mutation_reissue_reminder(fingerprint) {
                ctx.llm_messages.push(ChatMessage::text(
                    "system",
                    crate::prompts::MUTATION_REISSUE_REMINDER,
                ));
                self.push_oxloop_event(
                    ctx.request.session_id,
                    OxLoopEvent::new(
                        "oxloop.mutation_reissue.nudge",
                        Some(ctx.iteration),
                        "Advisory: failed mutation re-issued — verify applied state before \
                         repeating",
                    )
                    .with_payload(serde_json::json!({
                        "mode": "advisory",
                        "tool": fingerprint.0,
                    })),
                )
                .await;
            }
        }
    }

    /// A call repeating an earlier failure class means the model is retrying
    /// without recovering: nudge it to re-read, follow the recovery hint,
    /// adjust, or stop and summarize. Carries the A4.2 advisory ladder for the
    /// trusted tier, and retains the last failing fingerprint across read-only
    /// and todo turns so a root failure cannot evade the tripwire.
    pub(crate) async fn watch_repeated_failure(
        &self,
        ctx: &mut ToolBranchContext<'_>,
        evidence: FailureEvidence<'_>,
        successful_fingerprints: &[(String, u64)],
        successful_args_previews: &[String],
        made_progress: bool,
    ) -> Result<()> {
        let FailureEvidence {
            fingerprints: failing_fingerprints,
            calls: failing_calls,
            signatures: failure_signatures,
        } = evidence;
        // The failure-CLASS stall guard: same wall, different flags. The
        // fingerprint tripwires below key on the call itself, so a model
        // retrying one wall as `git show`, `git status`, `git log`,
        // `git --git-dir …` looks like fresh work to every one of them and
        // earns nothing (observed live: seven such retries plus eight policy
        // denials, zero nudge events). Group by (tool class, failure line)
        // instead and nudge the class. This one does NOT ride the posture
        // ladder — a class failing the same way is never evidence of progress
        // — but an operator pin still outranks it, and the nudge stays
        // advisory: it names the repeated line, never authorizes quitting.
        if config::Posture::pin_over_posture(
            self.config.agent.loop_config.repeated_thrash_failure,
            true,
        ) {
            // A class count only ever climbs, so it cannot tell a wall from a
            // fix-and-rerun loop. A successful progress-making call this
            // iteration is proof the loop is moving: start the tally over.
            if made_progress {
                ctx.holds.reset_failure_signatures();
            }
            let has_wave_channel = ctx
                .request
                .bindings
                .as_ref()
                .and_then(|bindings| bindings.wave_channel.as_ref())
                .is_some();
            if let Some((signature, repeats)) = ctx
                .holds
                .failure_signature_crossing(failure_signatures, FAILURE_SIGNATURE_STALL_REPEATS)
            {
                ctx.llm_messages.push(ChatMessage::text(
                    "system",
                    crate::prompts::failure_signature_stall(
                        &signature.0,
                        &signature.1,
                        repeats,
                        has_wave_channel,
                    ),
                ));
                self.push_oxloop_event(
                    ctx.request.session_id,
                    OxLoopEvent::new(
                        "oxloop.failure_signature.nudge",
                        Some(ctx.iteration),
                        format!(
                            "Nudged after {repeats} failures of one call class ({}): {}",
                            signature.0, signature.1
                        ),
                    )
                    .with_payload(serde_json::json!({
                        "mode": "hold",
                        "tool_class": signature.0,
                        "error_line": signature.1,
                        "repeats": repeats,
                    })),
                )
                .await;
            }
        }
        // Repeated-tool-failure detection: if any call this iteration
        // repeats the same underlying failure class as a previous
        // failing action, the model is stuck retrying without
        // recovering. Inject a corrective nudge so it re-reads the
        // target, follows the tool's recovery hint, adjusts, or stops
        // and summarizes — once the nudge budget is exhausted, the
        // iteration cap is the backstop.
        // A4.2 advisory ladder (trusted tier): the route-based thrash
        // nudges are off at this posture; the ladder is the only
        // completion-adjacent mechanism left. Reminders at 3, 5, and 8
        // repeats of the same call — gentle first, detailed after — and
        // they never hold, cap, strip a schema, or consult. A claimed
        // user turn (mid-run steering) resets both chains.
        if matches!(ctx.posture, config::Posture::Trusted) {
            let user_turns = ctx
                .llm_messages
                .iter()
                .filter(|message| message.role == "user")
                .count();
            if let Some(seen) = ctx.holds.advisory_seen_user_turns {
                if seen != user_turns {
                    ctx.holds.advisory_success.reset();
                    ctx.holds.advisory_failure.reset();
                }
            }
            ctx.holds.advisory_seen_user_turns = Some(user_turns);
            if let Some((count, crossed)) =
                ctx.holds.advisory_success.advance(successful_fingerprints)
            {
                let text = if count == 3 {
                    crate::prompts::ADVISORY_REPEAT_GENTLE.to_string()
                } else {
                    // The detailed rung names the repeated call and previews
                    // its arguments (dsh `argumentsPreviewChars: 500`): the
                    // model must see WHICH call is stuck, not just that a
                    // repeat exists. The preview rides the matching
                    // fingerprint's position in the same batch.
                    let preview = successful_fingerprints
                        .iter()
                        .rposition(|fingerprint| *fingerprint == crossed)
                        .and_then(|index| successful_args_previews.get(index))
                        .cloned()
                        .unwrap_or_default();
                    crate::prompts::advisory_repeat_detailed(&crossed.0, &preview)
                };
                ctx.llm_messages.push(ChatMessage::text("system", text));
                self.push_oxloop_event(
                    ctx.request.session_id,
                    OxLoopEvent::new(
                        "oxloop.repeated_tool_success.nudge",
                        Some(ctx.iteration),
                        format!("Advisory: identical tool success repeated {count} times"),
                    )
                    .with_payload(serde_json::json!({
                        "mode": "advisory",
                        "repeat_count": count,
                    })),
                )
                .await;
            }
            if let Some((count, crossed)) = ctx.holds.advisory_failure.advance(failing_fingerprints)
            {
                let text = if count == 3 {
                    crate::prompts::ADVISORY_REPEAT_GENTLE.to_string()
                } else {
                    // Same as the success rung: name the repeated call and
                    // preview its arguments; the failure ladder pairs the
                    // fingerprints with the calls position for position.
                    let preview = failing_fingerprints
                        .iter()
                        .rposition(|fingerprint| *fingerprint == crossed)
                        .and_then(|index| failing_calls.get(index))
                        .map(|(call, _)| arguments_preview(call))
                        .unwrap_or_default();
                    crate::prompts::advisory_repeat_detailed(&crossed.0, &preview)
                };
                ctx.llm_messages.push(ChatMessage::text("system", text));
                self.push_oxloop_event(
                    ctx.request.session_id,
                    OxLoopEvent::new(
                        "oxloop.repeated_tool_failure.nudge",
                        Some(ctx.iteration),
                        format!("Advisory: identical tool failure repeated {count} times"),
                    )
                    .with_payload(serde_json::json!({
                        "mode": "advisory",
                        "repeat_count": count,
                    })),
                )
                .await;
            }
        }
        if !failing_fingerprints.is_empty()
            && ctx.holds.repeated_tool_failure_nudges < MAX_REPEATED_TOOL_FAILURE_NUDGES
            && config::Posture::pin_over_posture(
                self.config.agent.loop_config.repeated_thrash_failure,
                GateTier::Balanced.arms_at(ctx.posture),
            )
            && (failing_fingerprints
                .iter()
                .any(|fp| ctx.holds.last_failed_call.as_ref() == Some(fp))
                || failing_calls.iter().any(|(current, current_digest)| {
                    ctx.holds
                        .recent_failed_calls
                        .iter()
                        .any(|(past, past_digest)| {
                            args_are_similar(current, past)
                                && (current_digest.is_none()
                                    || past_digest.is_none()
                                    || current_digest == past_digest)
                        })
                }))
        {
            ctx.holds.repeated_tool_failure_nudges += 1;
            self.apply_recovery_route(
                ctx.request,
                ctx.llm_messages,
                shared::recovery::RecoveryEvent::RepeatedToolFailure,
                ctx.holds.repeated_tool_failure_nudges,
                &[],
                Some("The same tool failure repeated without progress.".to_string()),
                Some(ctx.iteration),
            )
            .await?;
            self.push_oxloop_event(
                ctx.request.session_id,
                OxLoopEvent::new(
                    "oxloop.repeated_tool_failure.nudge",
                    Some(ctx.iteration),
                    "Nudging after an identical repeated tool failure",
                )
                .with_payload(serde_json::json!({ "mode": "hold" })),
            )
            .await;
        }
        // Retain the last failing fingerprint across read-only and
        // todo turns. Models often inspect or update their plan
        // between retries, so clearing the marker on every
        // successful read lets the same root failure evade the
        // tripwire. Real workspace progress starts a new failure
        // episode and clears the marker.
        if let Some(fingerprint) = failing_fingerprints.first().cloned() {
            ctx.holds.last_failed_call = Some(fingerprint);
        } else if made_progress {
            ctx.holds.last_failed_call = None;
        }
        for (current, current_digest) in failing_calls {
            if !ctx
                .holds
                .recent_failed_calls
                .iter()
                .any(|(past, _)| tool_call_fingerprint(past) == tool_call_fingerprint(current))
            {
                ctx.holds
                    .recent_failed_calls
                    .push_back((current.clone(), *current_digest));
                while ctx.holds.recent_failed_calls.len() > RECENT_FAILED_RING {
                    ctx.holds.recent_failed_calls.pop_front();
                }
            }
        }
        Ok(())
    }

    /// The mirror tripwire for calls that *succeed*: a verbatim repeat of a
    /// succeeding call means the model is spinning, and nothing else would
    /// break it out. Bookkeeping-only turns stay transparent to the chain.
    pub(crate) async fn watch_repeated_success(
        &self,
        ctx: &mut ToolBranchContext<'_>,
        successful_fingerprints: &[(String, u64)],
        bookkeeping_successes: usize,
    ) -> Result<()> {
        // Repeated-tool-SUCCESS detection: mirror of the failure
        // tripwire above. If any succeeding call this iteration is
        // identical to a succeeding call last iteration, the model is
        // spinning (e.g. re-reading the same file lines repeatedly).
        // Since the call succeeds, nothing else would break it out of
        // the loop; nudge it to act on what it has or stop.
        if !successful_fingerprints.is_empty()
            && ctx.holds.repeated_tool_success_nudges < MAX_REPEATED_TOOL_SUCCESS_NUDGES
            && config::Posture::pin_over_posture(
                self.config.agent.loop_config.repeated_thrash_success,
                GateTier::Balanced.arms_at(ctx.posture),
            )
            && successful_fingerprints
                .iter()
                .any(|fp| ctx.holds.last_successful_call.as_ref() == Some(fp))
        {
            ctx.holds.repeated_tool_success_nudges += 1;
            self.apply_recovery_route(
                ctx.request,
                ctx.llm_messages,
                shared::recovery::RecoveryEvent::RepeatedToolSuccess,
                ctx.holds.repeated_tool_success_nudges,
                &[],
                Some("The same successful inspection call repeated without progress.".to_string()),
                Some(ctx.iteration),
            )
            .await?;
            self.push_oxloop_event(
                ctx.request.session_id,
                OxLoopEvent::new(
                    "oxloop.repeated_tool_success.nudge",
                    Some(ctx.iteration),
                    "Nudging after an identical repeated tool success",
                )
                .with_payload(serde_json::json!({
                    "mode": "hold",
                    "nudge_count": ctx.holds.repeated_tool_success_nudges,
                    "nudge_cap": MAX_REPEATED_TOOL_SUCCESS_NUDGES,
                })),
            )
            .await;
        }
        // Record this iteration's succeeding fingerprint so the next
        // iteration can detect a verbatim repeat. A bookkeeping-only
        // iteration (todo/update_plan) is *transparent* to the chain —
        // it neither counts nor resets — so `read X → update_plan →
        // read X` still reads as a repeated read; an iteration with no
        // successful calls at all still clears it (a failing/prose
        // turn isn't a repeat candidate, and re-reading after a
        // failed edit is legitimate recovery, not thrash).
        ctx.holds.last_successful_call = next_success_chain_candidate(
            ctx.holds.last_successful_call.take(),
            successful_fingerprints,
            bookkeeping_successes,
        );
        Ok(())
    }

    /// The inspection nudge: the per-turn no-progress streak and the cumulative
    /// repeated-evidence counter share one nudge budget, because the counter is
    /// what catches turn-by-turn fresh-needle laundering.
    pub(crate) async fn maybe_nudge_inspection_thrash(
        &self,
        ctx: &mut ToolBranchContext<'_>,
    ) -> Result<()> {
        let next_inspection_nudge_at = ctx
            .holds
            .inspection
            .next_nudge_at(ctx.inspection_nudge_after);
        // Two thrash signals share the nudge budget: the per-turn
        // no-progress streak and the cumulative repeated-evidence
        // call counter (F19 final — the counter is what catches a
        // turn-by-turn fresh-needle laundering pattern).
        let next_repeat_nudge_at = ctx
            .inspection_repeat_nudge_after
            .saturating_mul(usize::from(
                ctx.holds.inspection.nudge_count.saturating_add(1),
            ));
        let inspection_thrash_threshold_hit = inspection_thrash_detected(
            ctx.holds.inspection.no_progress_streak,
            ctx.holds.inspection.repeat_calls,
            next_inspection_nudge_at,
            next_repeat_nudge_at,
            inspection_grace_armed(
                self.config.agent.loop_config.inspection_grace_seconds,
                ctx.inspection_grace_started.elapsed(),
                ctx.holds.inspection.first_workspace_progress_at.is_some(),
            ),
        );
        if inspection_thrash_threshold_hit
            && ctx.holds.inspection.nudge_budget_left()
            && config::Posture::pin_over_posture(
                self.config.agent.loop_config.inspection_guard,
                GateTier::Balanced.arms_at(ctx.posture),
            )
        {
            let is_final_nudge = ctx.holds.inspection.note_nudged();
            self.apply_recovery_route(
                ctx.request,
                ctx.llm_messages,
                if is_final_nudge {
                    shared::recovery::RecoveryEvent::InspectionFinal
                } else {
                    shared::recovery::RecoveryEvent::InspectionThrash
                },
                ctx.holds.inspection.nudge_count,
                &[],
                Some("The model has spent repeated turns inspecting without producing new evidence or workspace progress.".to_string()),
                Some(ctx.iteration),
            )
            .await?;
            self.push_oxloop_event(
                ctx.request.session_id,
                OxLoopEvent::new(
                    "oxloop.inspection.nudge",
                    Some(ctx.iteration),
                    format!(
                        "Nudging after repeated inspection without progress \
                         (no-progress streak {}, repeated-evidence calls {})",
                        ctx.holds.inspection.no_progress_streak, ctx.holds.inspection.repeat_calls
                    ),
                )
                .with_payload(serde_json::json!({
                    "mode": "hold",
                    "no_progress_streak": ctx.holds.inspection.no_progress_streak,
                    "repeated_evidence_calls": ctx.holds.inspection.repeat_calls,
                    "nudge_count": ctx.holds.inspection.nudge_count,
                    "nudge_cap": MAX_INSPECTION_NUDGES,
                    "is_final": is_final_nudge,
                })),
            )
            .await;
        }
        Ok(())
    }

    /// The host-environment probe nudge: a run reading machine state it cannot
    /// reconfigure is stuck behind an environment failure, not a code question.
    /// One bounded steer per streak (`HOST_PROBE_NUDGE_AFTER`, cap
    /// `MAX_HOST_PROBE_NUDGES`), armed at Balanced like its neighbours and
    /// silent under `trusted` (scored cells pin it). A steer, never a block and
    /// never an approval prompt.
    pub(crate) async fn maybe_nudge_host_probe(
        &self,
        ctx: &mut ToolBranchContext<'_>,
    ) -> Result<()> {
        if !ctx.holds.host_probe.should_nudge() || !GateTier::Balanced.arms_at(ctx.posture) {
            return Ok(());
        }
        let probe_calls = ctx.holds.host_probe.streak;
        let sampled_paths = ctx.holds.host_probe.sampled.clone();
        let sampled = sampled_paths.join(", ");
        ctx.holds.host_probe.note_nudged();
        ctx.llm_messages.push(ChatMessage::text(
            "system",
            format!(
                "This run has made {probe_calls} read-only calls against the host \
                 environment ({sampled}) without changing the workspace. The environment \
                 is fixed for this run: the sandbox, PATH and package registries cannot be \
                 reconfigured from inside it, so more probing cannot change the answer. \
                 Stop inspecting the host; report what is done, what could not be verified \
                 because of it, and what the operator would need to change."
            ),
        ));
        self.push_oxloop_event(
            ctx.request.session_id,
            OxLoopEvent::new(
                "oxloop.environment.probe_nudge",
                Some(ctx.iteration),
                format!(
                    "Nudging after {probe_calls} host-environment probe calls without \
                     workspace progress ({sampled})"
                ),
            )
            .with_payload(serde_json::json!({
                "mode": "steer",
                "probe_calls": probe_calls,
                "sampled": sampled_paths,
                "nudge_count": ctx.holds.host_probe.nudges,
                "nudge_cap": MAX_HOST_PROBE_NUDGES,
            })),
        )
        .await;
        Ok(())
    }

    /// The delegation nudge: one bounded system note steering a
    /// sweep-shaped run toward `grug_agent`. Shape-triggered, never
    /// count-of-turns: it fires when the run has accumulated
    /// `delegation_nudge_after` explore-class calls with zero delegation
    /// calls, only when the family is on the run's wire with a bound
    /// roster, once per run, and only at postures the registry tier arms
    /// (silent under `trusted` — scored cells pin it, so a scored run
    /// never carries the steer). A steer, not a checkpoint: no hold, no
    /// billed stop, just the note.
    pub(crate) async fn maybe_nudge_delegation(
        &self,
        ctx: &mut ToolBranchContext<'_>,
    ) -> Result<()> {
        let after = self.config.agent.loop_config.delegation_nudge_after;
        if after == 0
            || ctx.holds.delegation_nudged
            || ctx.loop_overrides.delegation_roster.is_empty()
            || !config::Posture::pin_over_posture(
                self.config.agent.loop_config.delegation_nudge,
                GateTier::Balanced.arms_at(ctx.posture),
            )
        {
            return Ok(());
        }
        let (explore_calls, delegated) = delegation_nudge_shape(&ctx.trajectory.steps);
        if delegated || explore_calls < after {
            return Ok(());
        }
        ctx.holds.delegation_nudged = true;
        let wave_hint = if ctx.request_allowed_tool_names.contains("swarm_spawn") {
            ", or put two or more independent chunks in one `swarm_spawn` call so they \
             run concurrently"
        } else {
            ""
        };
        ctx.llm_messages.push(ChatMessage::text(
            "system",
            format!(
                "This run has made {explore_calls} read/search calls without delegating. If \
                 the remaining sweep is self-contained — many files whose results you only \
                 need summarized — hand it to a subagent: `grug_agent` with a \
                 self-contained prompt runs it in a fresh context and keeps those results \
                 out of yours{wave_hint}. If the work depends on this conversation, continue \
                 in-context and ignore this note."
            ),
        ));
        self.push_oxloop_event(
            ctx.request.session_id,
            OxLoopEvent::new(
                "oxloop.delegation.nudge",
                Some(ctx.iteration),
                format!(
                    "Steering a sweep-shaped run toward delegation \
                     ({explore_calls} explore calls, none delegated)"
                ),
            )
            .with_payload(serde_json::json!({
                "mode": "note",
                "explore_calls": explore_calls,
                "threshold": after,
                "roster": ctx.loop_overrides.delegation_roster,
            })),
        )
        .await;
        Ok(())
    }

    /// The parallel-work advisory: after this run's SECOND successful blocking
    /// delegation, tell the parent that any remaining independent tasks can go
    /// in ONE `swarm_spawn` call.
    ///
    /// Advisory, not a hold: no checkpoint, no billed stop, no extra model
    /// turn, and no change to ordered dispatch — the note rides the transcript
    /// the model already reads this iteration. Two delegations are not proof
    /// of independence, so the note says dependency stays serial instead of
    /// asserting a wave. It stays silent when the wave pair is not on this
    /// run's wire (nothing usable to mention), when a wave already ran, and
    /// when the only delegations were detached children (already concurrent)
    /// or rejected calls.
    pub(crate) async fn maybe_advise_parallel_delegation(
        &self,
        ctx: &mut ToolBranchContext<'_>,
    ) -> Result<()> {
        let wave_usable = super::swarm_gate_admits(
            "swarm_spawn",
            ctx.loop_overrides.swarm_tools,
            ctx.loop_overrides.grug_surface,
            !self.config.agent.loop_config.domain_tools_on_demand,
        );
        let advice = parallel_delegation_advice(
            &ctx.trajectory.steps,
            wave_usable,
            !ctx.loop_overrides.delegation_roster.is_empty(),
            config::Posture::pin_over_posture(
                self.config.agent.loop_config.delegation_nudge,
                GateTier::Balanced.arms_at(ctx.posture),
            ),
            ctx.holds.parallel_delegation_advised,
        );
        let Some(advice) = advice else {
            return Ok(());
        };
        let shape = delegation_parallel_shape(&ctx.trajectory.steps);
        ctx.holds.parallel_delegation_advised = true;
        ctx.llm_messages.push(ChatMessage::text("system", advice));
        self.push_oxloop_event(
            ctx.request.session_id,
            OxLoopEvent::new(
                "oxloop.delegation.parallel_advice",
                Some(ctx.iteration),
                format!(
                    "Advising a wave for remaining independent work after {} blocking \
                     delegations",
                    shape.blocking_successes
                ),
            )
            .with_payload(serde_json::json!({
                "mode": "note",
                "blocking_successes": shape.blocking_successes,
                "wave_tools": true,
            })),
        )
        .await;
        Ok(())
    }
}

/// A mid-drain decode failure has no provider ladder of its own — the stream
/// already opened — so the run re-sends the request a bounded number of times.
const MAX_STREAM_DECODE_RETRIES: u8 = 1;

/// The delegation nudge's shape probe: how many explore-class calls
/// (`read`/`grep`/`glob`) the run has made, and whether any delegation
/// family call (`grug_agent`/`swarm_spawn`) ever fired — the nudge arms on
/// the first and is suppressed forever by the second. Pure so the trigger
/// is testable without a run.
pub(crate) fn delegation_nudge_shape(steps: &[TrajectoryStep]) -> (usize, bool) {
    let mut explore_calls = 0usize;
    let mut delegated = false;
    for step in steps {
        for call in step.tool_calls.iter() {
            match call.name.as_str() {
                "read" | "grep" | "glob" => explore_calls += 1,
                "grug_agent" | "swarm_spawn" => delegated = true,
                _ => {}
            }
        }
    }
    (explore_calls, delegated)
}

/// What a run's delegation calls look like to the parallel-work advisory.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct DelegationParallelShape {
    /// Successful BLOCKING `grug_agent` delegations. A detached child does not
    /// count: its work is already running beside this turn, so the run is
    /// parallel by construction. A rejected call does not count either — a
    /// failed delegation is not a delegation (the same rule the flight
    /// receipt's `subagent_used` stamp applies).
    pub(crate) blocking_successes: usize,
    /// Whether a `swarm_spawn` already ran successfully on this run — the
    /// advisory has nothing left to offer once a wave is in flight or done.
    pub(crate) wave_used: bool,
}

/// The parallel-work advisory's shape probe: has this run finished two
/// blocking delegations in series, and is a wave still available?
///
/// Deliberately counts SUCCESSFUL BLOCKING children only. Two delegations are
/// not evidence of independence — dependent work legitimately runs serially —
/// so this probe never claims the tasks are independent; it only notices that
/// the run is paying children one at a time and tells the model that a wave
/// exists. Pure so every trigger/suppression case is testable without a run.
pub(crate) fn delegation_parallel_shape(steps: &[TrajectoryStep]) -> DelegationParallelShape {
    let mut shape = DelegationParallelShape::default();
    for step in steps {
        for result in step.tool_results.iter() {
            if result.error.is_some() {
                continue;
            }
            match result.tool_name.as_str() {
                "grug_agent" => {
                    // The detached outcome's own first line says so; a blocking
                    // child returns its digest instead.
                    if !result.output.contains("launched in the background") {
                        shape.blocking_successes += 1;
                    }
                }
                "swarm_spawn" if !result.output.contains("launched in the background") => {
                    shape.wave_used = true;
                }
                _ => {}
            }
        }
    }
    shape
}

/// The parallel-work advisory's decision, in one pure place: the note to push,
/// or `None` when this run has nothing to hear.
///
/// Every suppression lives here so the "fires once, and only when a wave is
/// usable" contract is testable without a run: an already-advised run, no bound
/// roster (the family is not on the wire), a posture whose tier does not arm
/// the nudge, no usable wave tool, a wave already used, or fewer than two
/// successful blocking delegations. Detached children are not counted by
/// [`delegation_parallel_shape`] — they are already concurrent.
pub(crate) fn parallel_delegation_advice(
    steps: &[TrajectoryStep],
    wave_usable: bool,
    roster_bound: bool,
    posture_armed: bool,
    already_advised: bool,
) -> Option<String> {
    if already_advised || !roster_bound || !posture_armed || !wave_usable {
        return None;
    }
    let shape = delegation_parallel_shape(steps);
    if shape.wave_used || shape.blocking_successes < 2 {
        return None;
    }
    Some(format!(
        "This run has now finished {} subagent tasks one at a time. If any of the \
         remaining work is independent of the rest — tasks that do not need each other's \
         results — put them in ONE `swarm_spawn` call so they run concurrently; it returns \
         every child's result in a single call. Work that depends on another result should \
         stay in sequence (in this context, or as blocking `grug_agent` calls).",
        shape.blocking_successes
    ))
}

/// Upper bound on mid-run auto-compactions at the iteration boundary (the
/// projected total crossing the effective window). The run-start path
/// compacts on the same basis once; this bounds the boundary site so a
/// session whose retained window alone overflows the model cannot compact
/// every iteration. Past the cap the provider's overflow error surfaces,
/// where the separately-bounded overflow-recovery ladder takes over.
const MAX_MIDRUN_COMPACTIONS: usize = 2;

/// Upper bound on mid-run FORCED compactions (the deterministic tier at
/// `budget × compaction_force_ratio`). A successful compaction sheds the
/// older prefix, so re-crossing the ratio takes real growth — but a session
/// whose retained window alone sits past the ratio would otherwise compact
/// every iteration. Generous next to the wall guard's 2: a long-horizon run
/// legitimately re-crosses the ratio many times, and the wall tier keeps its
/// own separate budget for genuine wall crossings.
const MAX_FORCED_COMPACTIONS: usize = 8;

/// Remove the parts selected by `should_drop`, rebuilding only changed
/// messages. A text-only survivor becomes a plain string so providers do not
/// receive an array containing just one text part.
fn strip_parts(messages: &mut [ChatMessage], should_drop: impl Fn(&ContentPart) -> bool) -> usize {
    let mut dropped = 0;
    for message in messages.iter_mut() {
        let MessageContent::MultiModal(parts) = &message.content else {
            continue;
        };
        let before = dropped;
        let mut retained = Vec::with_capacity(parts.len());
        for part in parts {
            if should_drop(part) {
                dropped += 1;
            } else {
                retained.push(part.clone());
            }
        }
        if dropped == before {
            continue;
        }
        message.content = match retained.as_slice() {
            [] => MessageContent::Text(String::new()),
            [ContentPart::Text { text }] => MessageContent::Text(text.clone()),
            _ => MessageContent::MultiModal(retained),
        };
    }
    dropped
}

/// Drop every non-text content part in place and report how many went.
pub(crate) fn strip_media_parts(messages: &mut [ChatMessage]) -> usize {
    strip_parts(messages, |part| !matches!(part, ContentPart::Text { .. }))
}

/// Drop only `input_audio` parts, preserving every image and text part.
pub(crate) fn strip_audio_parts(messages: &mut [ChatMessage]) -> usize {
    strip_parts(messages, |part| {
        matches!(part, ContentPart::InputAudio { .. })
    })
}

/// What the provider call and its recovery ladder decided for one turn.
pub(crate) enum ProviderCallOutcome {
    /// The provider answered; carry on with this turn. Boxed so the enum's
    /// small variants stay small next to a whole `ModelTurn`.
    Turn(Box<ModelTurn>),
    /// The turn was recovered — the loop retries it.
    RetryTurn,
    /// The run was cancelled mid-call; the loop stops.
    Cancelled,
}

/// The provider-call phase's state: everything the call and its recovery
/// ladder read or move, threaded through one context the same way the tool
/// branch takes `ToolBranchContext`.
pub(crate) struct ProviderCallContext<'a> {
    pub(crate) request: &'a PromptRunRequest<'a>,
    pub(crate) iteration: usize,
    pub(crate) llm_messages: &'a mut Vec<ChatMessage>,
    pub(crate) holds: &'a mut HoldState,
    pub(crate) budget: &'a mut IterationBudget,
    pub(crate) cancellation: &'a Arc<AtomicBool>,
    pub(crate) trajectory: &'a mut TrajectoryRecord,
    pub(crate) final_response: &'a mut AgentResponse,
    pub(crate) emitter: &'a crate::activity::ActivityEmitter,
}

impl Agent {
    /// One provider call and the whole recovery ladder behind it: a
    /// cancellation mid-call, a context overflow that forces a deterministic
    /// compaction checkpoint, a tool-argument parse error worth re-prompting,
    /// and the transient retry. Anything else surfaces the provider error.
    pub(crate) async fn fetch_model_turn(
        &self,
        ctx: &mut ProviderCallContext<'_>,
        turn_source: &dyn turn_source::TurnSource,
        request_tool_schemas: &[ToolSchema],
        requested_tool_choice: ToolChoice,
        original_user_message: Option<ChatMessage>,
        frozen_stable_brief: Option<&str>,
    ) -> Result<ProviderCallOutcome> {
        let fetch_started = std::time::Instant::now();
        match turn_source
            .fetch_turn(
                ctx.llm_messages,
                request_tool_schemas,
                requested_tool_choice,
            )
            .await
        {
            Ok(turn) => {
                // The per-iteration provider call is the latency sample the
                // auto-summary budget derives from: same provider, and the
                // cache-warm summarizer replay prices like this very call.
                self.summary_latency.observe(fetch_started.elapsed());
                Ok(ProviderCallOutcome::Turn(Box::new(turn)))
            }
            Err(err) => {
                if ctx.cancellation.load(Ordering::SeqCst)
                    || ctx
                        .request
                        .bindings
                        .as_ref()
                        .is_some_and(|bindings| bindings.cancellation.is_cancelled())
                {
                    self.finalize_cancelled_run(
                        ctx.request,
                        ctx.trajectory,
                        ctx.final_response,
                        ctx.emitter,
                        err.to_string(),
                    )
                    .await;
                    return Ok(ProviderCallOutcome::Cancelled);
                }
                // An endpoint with no `input_audio` variant (DeepSeek answers
                // with a 422 naming the unknown variant) still accepts text
                // and images. Drop only audio so vision stays intact, and
                // keep the note in context so the model stops asking to hear.
                if err.is_audio_content_refusal() && ctx.holds.audio_refusals == 0 {
                    let dropped = strip_audio_parts(ctx.llm_messages);
                    if dropped > 0 {
                        ctx.holds.audio_refusals += 1;
                        ctx.budget.refund();
                        ctx.llm_messages.push(ChatMessage::text(
                            "system",
                            "Audio unavailable: this endpoint rejected the audio input as unsupported. Audio was removed for this run; continue without listening, do not call listen_audio again, and state what you cannot verify.",
                        ));
                        self.push_oxloop_event(
                            ctx.request.session_id,
                            OxLoopEvent::new(
                                "oxloop.media.audio_removed_retry",
                                Some(ctx.iteration),
                                "Endpoint does not support audio input; retrying without audio",
                            )
                            .with_payload(serde_json::json!({
                                "dropped_parts": dropped,
                                "provider_message": err.to_string(),
                            })),
                        )
                        .await;
                        return Ok(ProviderCallOutcome::RetryTurn);
                    }
                }
                // A text-only endpoint answers an `image_url`/`input_audio`
                // part with a content-type refusal (GLM `1210`). The media
                // was context, not the request's purpose, so drop every
                // non-text part, retry the same turn once, and leave the
                // operator a note naming what went missing — a whole run
                // must not die because a profile cannot see the picture.
                if err.is_media_content_refusal() && ctx.holds.media_refusals == 0 {
                    let dropped = strip_media_parts(ctx.llm_messages);
                    if dropped > 0 {
                        ctx.holds.media_refusals += 1;
                        // No model progress was made: refund the turn this
                        // iteration consumed, exactly like the malformed-arg
                        // and stream-decode rungs above.
                        ctx.budget.refund();
                        self.push_oxloop_event(
                            ctx.request.session_id,
                            OxLoopEvent::new(
                                "oxloop.media.text_only_retry",
                                Some(ctx.iteration),
                                "Profile refused an inline media part; retrying the turn text-only",
                            )
                            .with_payload(serde_json::json!({
                                "dropped_parts": dropped,
                                "provider_message": err.to_string(),
                            })),
                        )
                        .await;
                        return Ok(ProviderCallOutcome::RetryTurn);
                    }
                }
                // Overflow recovery: the provider
                // rejected the request as exceeding its real context
                // window — the chars/4 estimate (or the configured
                // `context_window_tokens`) just proved wrong. Force a
                // deterministic compaction checkpoint now (preview digest,
                // no LLM — recovery must not depend on another successful
                // provider call), then retry the same turn against the
                // compacted context. Bounded by `MAX_OVERFLOW_RECOVERIES`
                // so a pathological window cannot loop forever.
                if err.is_context_overflow()
                    && self.config.agent.loop_config.overflow_recovery
                    && ctx.holds.overflow_recoveries
                        < self.config.agent.loop_config.overflow_recovery_max_attempts
                {
                    ctx.holds.overflow_recoveries += 1;
                    match self
                        .force_overflow_compaction(ctx.request.session_id, ctx.iteration)
                        .await
                    {
                        Ok(true) => {
                            // The loop's messages were built before the
                            // recovery checkpoint existed; rebuild from the
                            // compacted context so the retried turn
                            // actually sends fewer tokens.
                            match self
                                .rebuild_prompt_after_compaction(
                                    ctx.request,
                                    original_user_message.clone(),
                                    frozen_stable_brief,
                                )
                                .await
                            {
                                Ok(rebuilt) => *ctx.llm_messages = rebuilt.llm_messages,
                                Err(error) => {
                                    warn!(
                                        error = %error,
                                        session = %ctx.request.session_id,
                                        "prompt rebuild after overflow recovery failed; retrying with the current prompt"
                                    );
                                }
                            }
                            self.push_oxloop_event(
                                    ctx.request.session_id,
                                    OxLoopEvent::new(
                                        "oxloop.compaction.overflow",
                                        Some(ctx.iteration),
                                        "Forced deterministic compaction after provider context overflow",
                                    ),
                                )
                                .await;
                            return Ok(ProviderCallOutcome::RetryTurn);
                        }
                        Ok(false) => {
                            warn!(
                                session = %ctx.request.session_id,
                                "Context overflow with nothing left to shed; surfacing the error"
                            );
                        }
                        Err(error) => {
                            warn!(
                                error = %error,
                                session = %ctx.request.session_id,
                                "Overflow-recovery compaction failed; surfacing the original error"
                            );
                        }
                    }
                } else if err.is_context_overflow() {
                    // The provider rejected the request as over-window but no
                    // recovery ran — the ladder is disabled by config or its
                    // per-run budget is spent. Name that in the ledger so the
                    // surfaced 400 is readable as "recovery exhausted", never
                    // "compaction never tried".
                    self.push_oxloop_event(
                        ctx.request.session_id,
                        OxLoopEvent::new(
                            "oxloop.compaction.overflow_unhandled",
                            Some(ctx.iteration),
                            if self.config.agent.loop_config.overflow_recovery {
                                "Context overflow with the recovery budget spent; \
                                 surfacing the provider error"
                            } else {
                                "Context overflow while overflow recovery is disabled; \
                                 surfacing the provider error"
                            },
                        )
                            .with_payload(serde_json::json!({
                                "overflow_recovery": self.config.agent.loop_config.overflow_recovery,
                                "recoveries_spent": ctx.holds.overflow_recoveries,
                                "max_recoveries": self.config.agent.loop_config.overflow_recovery_max_attempts,
                                "midrun_compactions": ctx.holds.midrun_compactions,
                            })),
                    )
                    .await;
                }
                // Recoverable: the model returned a tool call whose
                // `arguments` failed to parse as JSON. This is transient on
                // weak-tool-adherence models (the call is otherwise valid;
                // the arguments string was malformed). Re-prompt and retry
                // up to the budget before giving up. Mirrors the
                // empty-final-response retry below.
                if err.is_tool_argument_parse_error()
                    && ctx.holds.malformed_tool_arg_retries
                        < self
                            .config
                            .agent
                            .loop_config
                            .malformed_tool_arg_retries
                            .min(u8::MAX as usize) as u8
                {
                    ctx.holds.malformed_tool_arg_retries += 1;
                    // Refund the turn this iteration consumed: a
                    // tool-argument parse error produced no model progress
                    // (no assistant text, no executed tool), so charging a
                    // full turn for it would let a weak-tool-adherence
                    // model exhaust its budget purely on parsing retries.
                    // The retry counter above is the real bound on retries.
                    ctx.budget.refund();
                    let error_text = err.to_string();
                    self.apply_recovery_route(
                        ctx.request,
                        ctx.llm_messages,
                        shared::recovery::RecoveryEvent::MalformedToolArguments,
                        ctx.holds.malformed_tool_arg_retries,
                        &[("{error}", &error_text)],
                        Some(error_text.clone()),
                        Some(ctx.iteration),
                    )
                    .await?;
                    self.push_oxloop_event(
                        ctx.request.session_id,
                        OxLoopEvent::new(
                            "oxloop.tool_argument.retry",
                            Some(ctx.iteration),
                            "Retrying after malformed tool-call arguments",
                        ),
                    )
                    .await;
                    return Ok(ProviderCallOutcome::RetryTurn);
                }
                // The provider ladder wraps only the stream open and the
                // single request, so a mid-drain decode failure has no ladder
                // of its own. One bounded re-send covers the class;
                // status-bearing and overflow-shaped bodies keep their own
                // paths above.
                if err.is_stream_decode_failure()
                    && ctx.holds.stream_decode_retries < MAX_STREAM_DECODE_RETRIES
                {
                    ctx.holds.stream_decode_retries += 1;
                    ctx.budget.refund();
                    self.push_oxloop_event(
                        ctx.request.session_id,
                        OxLoopEvent::new(
                            "oxloop.stream.decode.retry",
                            Some(ctx.iteration),
                            "Re-sending the turn after a mid-stream decode failure",
                        ),
                    )
                    .await;
                    return Ok(ProviderCallOutcome::RetryTurn);
                }
                // The turn watchdog bounds one attempt, not the run. An
                // attempt that produced no model output for `max_turn_seconds`
                // is aborted so nothing hangs forever, and the run re-prompts
                // with a directive to resume. Output re-arms the budget, so a
                // slow or long-thinking provider keeps generating instead of
                // being cut; the iteration budget and the run deadline are the
                // stop, never a provider verdict with no artifact and no
                // chance to answer (live 2026-12-07: a `mimo` cell died here
                // at 1800s mid-think).
                if err.is_turn_watchdog() {
                    ctx.holds.turn_watchdog_retries =
                        ctx.holds.turn_watchdog_retries.saturating_add(1);
                    ctx.llm_messages.push(ChatMessage::text(
                        "system",
                        crate::prompts::turn_watchdog_nudge(ctx.holds.turn_watchdog_retries),
                    ));
                    self.push_oxloop_event(
                        ctx.request.session_id,
                        OxLoopEvent::new(
                            "oxloop.turn_watchdog.nudge",
                            Some(ctx.iteration),
                            "Retrying after the turn watchdog ended an attempt with no model output",
                        )
                        .with_payload(serde_json::json!({
                            "attempt": ctx.holds.turn_watchdog_retries,
                            "max_turn_seconds": self.config.agent.loop_config.max_turn_seconds,
                        })),
                    )
                    .await;
                    return Ok(ProviderCallOutcome::RetryTurn);
                }
                // A ladder death carries its attempt count via the
                // provider-attempts marker (see
                // `llm_providers::take_error_provider_attempts`), so the run
                // row keeps the retries-visible view of a failed call while
                // the operator-facing error text stays marker-free.
                let (err, error_provider_attempts) =
                    llm_providers::take_error_provider_attempts(err);
                if let Some(attempts) = error_provider_attempts {
                    // Accumulate, mirroring `add_usage`: the run may
                    // already carry attempts from earlier billed turns.
                    let current = ctx.trajectory.provider_attempts.unwrap_or(0);
                    ctx.trajectory.provider_attempts = Some(current.saturating_add(attempts));
                    let current_retries = ctx.trajectory.provider_retry_count.unwrap_or(0);
                    ctx.trajectory.provider_retry_count =
                        Some(current_retries.saturating_add(attempts.saturating_sub(1)));
                }
                ctx.trajectory.status = RunStatus::LlmError.as_str().to_string();
                ctx.trajectory.error = Some(err.to_string());
                ctx.trajectory.finished_at = Some(Utc::now());
                ctx.emitter.emit(AgentActivity::RunCompleted {
                    status: RunStatus::LlmError.as_str().to_string(),
                    content: String::new(),
                    reasoning: None,
                    error: Some(err.to_string()),
                });
                self.finish_oxloop_run(ctx.request.session_id, RunStatus::LlmError)
                    .await;
                self.persist_agent_run_audit(ctx.trajectory, AuditPersistMode::Terminal)
                    .await;
                // Terminal provider-failure triage (G6): classify the
                // error, self-heal the deterministic reasoning-replay
                // class, and leave the operator a transcript-visible hint
                // naming the lever for the class. Best-effort — the
                // original error must still propagate below.
                self.attach_provider_failure_hint(
                    ctx.request.session_id,
                    ctx.iteration,
                    &err,
                    ctx.request.route_context.as_ref(),
                    None,
                )
                .await;
                self.cancellations
                    .write()
                    .await
                    .remove(ctx.request.session_id);
                self.clear_oxloop_run(ctx.request.session_id).await;
                Err(err)
            }
        }
    }
}

/// The turn-accounting phase's state: everything the usage capture and the
/// per-turn watches read or move after the provider call returns, threaded
/// through one context the same way the tool branch takes
/// `ToolBranchContext`.
pub(crate) struct TurnAccountingContext<'a> {
    pub(crate) request: &'a PromptRunRequest<'a>,
    pub(crate) iteration: usize,
    pub(crate) llm_messages: &'a Vec<ChatMessage>,
    pub(crate) holds: &'a mut HoldState,
    pub(crate) trajectory: &'a mut TrajectoryRecord,
    pub(crate) emitter: &'a crate::activity::ActivityEmitter,
    pub(crate) tool_surface_tokens: usize,
}

/// What one iteration's tool results say about the model: which calls
/// failed, which succeeded, which mutations were re-issued, how many were
/// bookkeeping, and how many successful non-progress calls presented new
/// evidence versus re-presented evidence. The thrash watches downstream read
/// exactly this — the per-result memory/message loop already walked the
/// results, so they are classified here rather than re-walked.
pub(crate) struct IterationFingerprints {
    pub(crate) failing_fingerprints: Vec<(String, u64)>,
    pub(crate) failing_calls: Vec<(ToolCall, Option<u64>)>,
    /// Position-matched to `failing_calls` where a class exists: the failure
    /// CLASS of each failed call — normalized tool plus the last line the
    /// failure itself carried (never the synthetic exit verdict, and absent
    /// for a failure that carries no line at all). The stall guard reads these
    /// because the fingerprints above key on the call itself and cannot see
    /// one wall retried with different flags.
    pub(crate) failure_signatures: Vec<(String, String)>,
    pub(crate) successful_fingerprints: Vec<(String, u64)>,
    /// Position-matched to `successful_fingerprints`: the advisory's
    /// detailed rung names the repeated call and previews its arguments.
    pub(crate) successful_args_previews: Vec<String>,
    pub(crate) mutation_reissues: Vec<(String, u64)>,
    pub(crate) bookkeeping_successes: usize,
    pub(crate) fresh_inspection_calls: usize,
    pub(crate) repeated_inspection_calls: usize,
}

/// This iteration's failure evidence, three views of the same results: the
/// fingerprint chain (verbatim and near-identical repeats), the calls
/// themselves (position-matched previews), and each failure's CLASS
/// (normalized tool + failure line, which is what sees one wall retried
/// with different flags).
pub(crate) struct FailureEvidence<'a> {
    pub(crate) fingerprints: &'a [(String, u64)],
    pub(crate) calls: &'a [(ToolCall, Option<u64>)],
    pub(crate) signatures: &'a [(String, String)],
}

impl Agent {
    /// Classify this iteration's results for the watches that run after
    /// them: the repeated-failure tripwire, the re-issue reminder, the
    /// success mirror, and the inspection-progress accounting.
    fn collect_iteration_fingerprints(
        &self,
        ctx: &mut ToolBranchContext<'_>,
        executed_tools: &[(ToolCall, ToolResult, shared::types::ToolCallTiming)],
    ) -> IterationFingerprints {
        // Collect fingerprints of the failing calls this iteration for
        // the repeated-tool-failure tripwire below. Built alongside the
        // per-result memory/llm_messages loop so we don't re-walk the
        // results a second time.
        let mut failing_fingerprints: Vec<(String, u64)> = Vec::new();
        let mut failing_calls: Vec<(ToolCall, Option<u64>)> = Vec::new();
        let mut failure_signatures: Vec<(String, String)> = Vec::new();
        // And of the succeeding calls, for the repeated-success
        // tripwire (a model can thrash on *succeeding* identical
        // reads just as easily as on failing ones).
        let mut successful_fingerprints: Vec<(String, u64)> = Vec::new();
        // The arguments previews ride beside the fingerprints: the advisory's
        // detailed rung names the repeated call AND its arguments (dsh
        // `argumentsPreviewChars`), and the fingerprint's hash is not
        // reversible.
        let mut successful_args_previews: Vec<String> = Vec::new();
        // Failed mutations the model re-issued this iteration — fingerprints
        // already recorded from an earlier iteration's failure. Each is a
        // "did the earlier attempt actually apply?" moment; the reminder
        // below fires once per fingerprint.
        let mut mutation_reissues: Vec<(String, u64)> = Vec::new();
        let mut bookkeeping_successes = 0usize;
        for (tool_call, tool_result, _) in executed_tools.iter() {
            if tool_result.error.is_some() {
                failing_calls.push((tool_call.clone(), process_failure_digest(tool_result)));
                failing_fingerprints.push(tool_failure_fingerprint(tool_call, tool_result));
                if let Some(signature) = failure_signature(tool_call, tool_result) {
                    failure_signatures.push(signature);
                }
                if self.tools.is_mutation(&tool_call.name) {
                    let fingerprint = tool_call_fingerprint(tool_call);
                    if ctx.holds.note_failed_mutation(fingerprint.clone()) {
                        mutation_reissues.push(fingerprint);
                    }
                }
            } else if is_success_chain_transparent(tool_call) {
                bookkeeping_successes += 1;
            } else {
                successful_fingerprints.push(tool_call_fingerprint(tool_call));
                successful_args_previews.push(arguments_preview(tool_call));
            }
            if tool_call.name == "process_exec" {
                let mut line = String::new();
                if let Some(command) = tool_call.arguments.get("command").and_then(|v| v.as_str()) {
                    line.push_str(command);
                }
                if let Some(args) = tool_call.arguments.get("args").and_then(|v| v.as_array()) {
                    for arg in args.iter().filter_map(|a| a.as_str()) {
                        line.push(' ');
                        line.push_str(arg);
                    }
                }
                if !line.trim().is_empty() && ctx.exec_commands.len() < 64 {
                    ctx.exec_commands.push(line);
                }
            }
            if let Some(paths) = tool_result
                .data
                .as_ref()
                .and_then(|data| data.get("changed_paths"))
                .and_then(|paths| paths.as_array())
            {
                ctx.files_touched.extend(
                    paths
                        .iter()
                        .filter_map(|path| path.as_str())
                        .map(str::to_string),
                );
            }
            if let Some(commit) = tool_result
                .data
                .as_ref()
                .and_then(|data| data.get("commit"))
                .and_then(|commit| commit.as_object())
            {
                let sha = commit.get("sha").and_then(|v| v.as_str()).unwrap_or("");
                let subject = commit.get("subject").and_then(|v| v.as_str()).unwrap_or("");
                let line = if subject.is_empty() {
                    sha.to_string()
                } else {
                    format!("{sha} {subject}")
                };
                if !line.is_empty() && !ctx.commits_landed.contains(&line) {
                    ctx.commits_landed.push(line);
                }
            }
        }
        // Per-call inspection accounting: how many of this turn's
        // successful non-progress calls presented NEW evidence vs
        // re-presented evidence already in the set (window changes
        // collapse — `inspection_fingerprint`). A mixed turn
        // [re-read, fresh grep] is one repeat plus one fresh call.
        let mut fresh_inspection_calls = 0usize;
        let mut repeated_inspection_calls = 0usize;
        for (tool_call, tool_result, _) in executed_tools.iter() {
            if tool_result.error.is_none() && !self.tool_call_makes_progress(tool_call) {
                if ctx
                    .holds
                    .inspection
                    .fingerprints
                    .insert(inspection_fingerprint(tool_call))
                {
                    fresh_inspection_calls += 1;
                } else {
                    repeated_inspection_calls += 1;
                }
            }
        }
        IterationFingerprints {
            failing_fingerprints,
            failing_calls,
            failure_signatures,
            successful_fingerprints,
            successful_args_previews,
            mutation_reissues,
            bookkeeping_successes,
            fresh_inspection_calls,
            repeated_inspection_calls,
        }
    }
}

/// The tool-branch phase's mutable state: everything one tool-bearing
/// iteration reads or moves, threaded through one context the same way the
impl Agent {
    /// Whether a mutation or focused command failed, which is what re-locks
    /// the model onto action-only tools rather than letting it thrash.
    async fn assess_iteration_outcome(
        &self,
        executed_tools: &[(ToolCall, ToolResult, shared::types::ToolCallTiming)],
    ) -> bool {
        // A failed mutation or focused command still needs recovery
        // context. Re-locking the model into action-only tools after a
        // bad patch prevents the read/retry cycle that mature coding
        // agents rely on and turns one stale hunk into a long thrash.
        let action_failed = executed_tools.iter().any(|(tool_call, tool_result, _)| {
            tool_result.error.is_some() && self.tool_name_makes_progress(&tool_call.name)
        });

        action_failed
    }
}

/// final-answer gates take `FinalAnswerContext`.
pub(crate) struct ToolBranchContext<'a> {
    pub(crate) request: &'a PromptRunRequest<'a>,
    pub(crate) iteration: usize,
    pub(crate) llm_messages: &'a mut Vec<ChatMessage>,
    pub(crate) holds: &'a mut HoldState,
    pub(crate) trajectory: &'a mut TrajectoryRecord,
    pub(crate) emitter: &'a crate::activity::ActivityEmitter,
    pub(crate) plan_mode: bool,
    pub(crate) original_user_message: &'a Option<ChatMessage>,
    pub(crate) frozen_stable_brief: Option<&'a str>,
    pub(crate) request_allowed_tool_names: &'a HashSet<String>,
    pub(crate) loop_overrides: &'a SessionOverrides,
    pub(crate) files_touched: &'a mut std::collections::BTreeSet<String>,
    pub(crate) exec_commands: &'a mut Vec<String>,
    pub(crate) commits_landed: &'a mut Vec<String>,
    pub(crate) injected_instructions: &'a mut HashSet<std::path::PathBuf>,
    /// Run-start content-hash baseline per injected instruction file: the
    /// boundary compares the on-disk hash against it to detect a run-edited
    /// instruction file and serve a refresh. A file missing here (unreadable
    /// at seed time) keeps the old never-refresh behavior.
    pub(crate) injected_instruction_hashes:
        &'a mut std::collections::HashMap<std::path::PathBuf, u64>,
    pub(crate) ondemand_instruction_budget: &'a mut usize,
    /// The run's start instant: the clock the on-demand injector reads to tell
    /// an instruction file that predates the run from one this run (or a
    /// concurrent process) just wrote.
    pub(crate) run_started: std::time::SystemTime,
    pub(crate) inspection_nudge_after: usize,
    pub(crate) inspection_repeat_nudge_after: usize,
    pub(crate) inspection_grace_started: std::time::Instant,
    /// The run's resolved posture — the tier map's input.
    pub(crate) posture: config::Posture,
}

impl Agent {
    /// Process one tool-bearing iteration: execute the requested calls in
    /// order, run the phase transitions, the thrash tripwires, the
    /// mutation-verifier footers, the memory/append loop, and the on-demand
    /// instruction injection, then persist the step. The caller continues
    /// the loop — the branch is single-exit.
    pub(crate) async fn process_tool_branch(
        &self,
        ctx: &mut ToolBranchContext<'_>,
        tool_calls: Vec<ToolCall>,
        response: ModelTurn,
    ) -> Result<()> {
        ctx.holds.tool_action_started = true;
        // A post-approval tool call is execution beginning — it disarms the
        // G3 execution nudge (firing site on the final-answer path) — EXCEPT
        // bookkeeping plan-tool updates: a `todo` tick is not execution, and
        // letting it disarm G3 is the fogmap shape (approve → todo tick →
        // wrap-up → done, nothing executed) (F-DP-55).
        let bookkeeping_batch = tool_calls.iter().all(|call| is_plan_tool(&call.name));
        if !bookkeeping_batch {
            ctx.holds.post_approval_tool_work |= ctx.holds.post_approval_nudge_armed;
        }
        debug!(tool_count = tool_calls.len(), "LLM requested tool calls");
        // This branch ends in `continue`, so `response` is dead after it.
        // Move the fields out of `response` once (usage is cheap to copy)
        // instead of cloning each string field 3–4 times below.
        let usage = response.usage;
        let content = response.content;
        let reasoning_content = response.reasoning_content;
        let reasoning_ms = response.reasoning_ms;
        let finish_reason = response.finish_reason;
        let stream_timing = response.stream_timing;
        let now = Utc::now();
        let mut step = TrajectoryStep {
            iteration: ctx.iteration,
            llm_content: content.clone(),
            finish_reason: finish_reason.clone(),
            tool_calls: tool_calls.clone(),
            tool_results: Vec::new(),
            tool_timings: Vec::new(),
            started_at: now,
            finished_at: None,
            llm_reasoning: reasoning_content.clone(),
            prompt_tokens: usage.prompt_tokens,
            completion_tokens: usage.completion_tokens,
            total_tokens: usage.total_tokens,
            reasoning_tokens: usage.reasoning_tokens,
            reasoning_tokens_estimate: estimate_visible_reasoning_tokens(
                reasoning_content.as_deref(),
            ),
            usage_source: usage.total_tokens_source.as_str().to_string(),
            provider_attempts: usage.provider_attempts,
            raw_usage: usage.raw_usage.clone(),
            stream_open_ms: stream_timing.open_ms,
            first_token_ms: stream_timing.first_token_ms,
            stream_decode_ms: stream_timing.decode_ms,
            reasoning_decode_ms: stream_timing.reasoning_decode_ms,
            content_decode_ms: stream_timing.content_decode_ms,
        };
        self.update_oxloop_run(ctx.request.session_id, |run| {
            run.steps.push(AgentStep {
                iteration: ctx.iteration,
                llm_content: content.clone(),
                finish_reason: finish_reason.clone(),
                tool_calls: tool_calls.clone(),
                tool_results: Vec::new(),
                started_at: step.started_at,
                finished_at: None,
                llm_reasoning: reasoning_content.clone(),
            });
        })
        .await;
        self.push_oxloop_event(
            ctx.request.session_id,
            OxLoopEvent::new(
                "oxloop.tool_calls.requested",
                Some(ctx.iteration),
                format!("Model requested {} tool call(s)", tool_calls.len()),
            ),
        )
        .await;

        // Build the assistant turn for the next LLM call *before*
        // moving `content` into the persisted Message below. The
        // ChatMessage only borrows `content` (`MessageContent::text(&content)`),
        // so doing this first lets the final owned use of `content` be a
        // move into the Message — saving one full `content` clone per
        // tool-call iteration (the model's response text, often multi-KB).
        ctx.llm_messages.push(ChatMessage {
            role: "assistant".to_string(),
            content: MessageContent::text(&content),
            tool_calls: Some(tool_calls.clone()),
            reasoning_content: reasoning_content.clone(),
            ..Default::default()
        });

        if let Some(message_id) = self
            .memory
            .append_message(
                ctx.request.session_id,
                Message {
                    id: None,
                    role: MessageRole::Assistant,
                    content,
                    timestamp: now,
                    tool_calls: Some(tool_calls.clone()),
                    tool_results: None,
                    attachments: Vec::new(),
                    tool_call_id: None,
                    reasoning_content,
                    reasoning_ms,
                    model: Some(self.llm.model().to_string()),
                    held: false,
                    origin: None,
                },
            )
            .await
        {
            ctx.emitter.emit(AgentActivity::TranscriptCommitted {
                message_id,
                tool_call_id: None,
            });
        }

        let inspection_only_turn = !tool_calls.is_empty()
            && tool_calls.iter().all(|tool_call| {
                // Updating the durable plan does not make workspace
                // progress. It remains executable during the action
                // phase so the model can reconcile its plan once, but
                // a todo-only turn must still consume the inspection
                // budget rather than resetting it indefinitely.
                (is_plan_tool(&tool_call.name)
                    || ctx.request_allowed_tool_names.contains(&tool_call.name)
                    || ctx.holds.inspection.action_phase_active)
                    && !self.tool_call_makes_progress(tool_call)
            });
        let plan_only_turn = tool_calls.iter().all(|tc| is_plan_tool(&tc.name));
        let strip_active = ctx.holds.inspection.action_phase_active
            && config::Posture::pin_over_posture(
                self.config.agent.loop_config.inspection_guard,
                GateTier::Handholding.arms_at(ctx.posture),
            );
        let executed_tools = if strip_active && inspection_only_turn && !plan_only_turn {
            self.reject_inspection_only_calls(ctx.request.session_id, tool_calls, ctx.emitter)
                .await
        } else {
            self.execute_tool_calls_ordered(
                ctx.request.session_id,
                ctx.request.channel,
                ctx.request.user_id,
                tool_calls,
                ctx.request_allowed_tool_names,
                ctx.emitter,
                ctx.request.bindings.as_ref(),
                ctx.plan_mode,
            )
            .await?
        };
        let made_progress = executed_tools.iter().any(|(tool_call, tool_result, _)| {
            tool_result.error.is_none() && self.tool_call_makes_progress(tool_call)
        });
        let action_failed = self.assess_iteration_outcome(&executed_tools).await;
        // A provider can emit a stale inspection call even after the
        // action phase removes read/grep/glob from the next schema.
        // Reject it, but keep the action phase active: reopening
        // inspection here lets a model that ignored the action-phase
        // instruction loop over fresh reads forever, which is exactly
        // the long-horizon failure this guard is meant to prevent.
        let blocked_inspection_turn = ctx.holds.inspection.action_phase_active
            && inspection_only_turn
            && !executed_tools.is_empty()
            && executed_tools
                .iter()
                .all(|(_, tool_result, _)| tool_result.error.is_some());
        if made_progress || action_failed {
            ctx.holds.inspection.note_action_phase_transition();
        }

        let IterationFingerprints {
            failing_fingerprints,
            failing_calls,
            failure_signatures,
            successful_fingerprints,
            successful_args_previews,
            mutation_reissues,
            bookkeeping_successes,
            fresh_inspection_calls,
            repeated_inspection_calls,
        } = self.collect_iteration_fingerprints(ctx, &executed_tools);
        let fresh_inspection_turn = inspection_only_turn && fresh_inspection_calls > 0;
        if blocked_inspection_turn {
            // The rejected stale call did not make progress: keep
            // the counters exhausted (see `InspectionGuard::note_blocked`).
            ctx.holds
                .inspection
                .note_blocked(ctx.inspection_nudge_after);
        } else if made_progress {
            ctx.holds.inspection.note_progress();
        } else if inspection_only_turn {
            // Fresh evidence does not erase accumulated repeats —
            // only workspace progress above does.
            ctx.holds
                .inspection
                .note_inspection_turn(fresh_inspection_turn, repeated_inspection_calls);
        } else {
            // Re-reading after a failed action is legitimate recovery,
            // not thrash — same carve-out as the success chain.
            ctx.holds.inspection.note_progress();
        }

        // Host-environment probes are their own thrash shape: read-only calls
        // aimed at machine state this run cannot reconfigure, with no
        // workspace mutation between them (`host_environment_probe`). They
        // keep a separate budget from the inspection guard because they catch
        // a different shape — every `~/.cargo` path is *fresh* evidence, so the
        // inspection counters never see the streak.
        if made_progress {
            ctx.holds.host_probe.note_progress();
        } else {
            let workspace = self.session_workspace(ctx.request.session_id).await;
            let home = std::env::home_dir();
            let samples: Vec<String> = executed_tools
                .iter()
                .filter_map(|(tool_call, _, _)| {
                    host_environment_probe(home.as_deref(), &workspace, tool_call)
                })
                .collect();
            if !samples.is_empty() {
                ctx.holds.host_probe.note_probes(&samples);
            }
        }

        // Mutation-verifier footers are deferred to after the whole
        // tool batch: a system message between two tool results of the
        // same assistant tool-call turn is a protocol violation on
        // strict OpenAI-compatible providers ("An assistant message
        // with 'tool_calls' must be followed by tool messages
        // responding to each 'tool_call_id'") and fails the request
        // with a 400. All tool responses stay contiguous; footers ride
        // after them.
        let mut deferred_footers: Vec<String> = Vec::new();
        self.emit_tool_results(ctx, executed_tools, &mut step, &mut deferred_footers)
            .await?;
        // The post-batch watch family — what the runner does once this
        // iteration's tool evidence is in hand. Each step is a named method on
        // the same `ToolBranchContext` the branch itself threads, so the branch
        // reads as branch instead of as a watch list.
        self.note_background_jobs(ctx, deferred_footers).await;
        self.watch_mutation_reissue(ctx, &mutation_reissues).await;
        self.watch_repeated_failure(
            ctx,
            FailureEvidence {
                fingerprints: &failing_fingerprints,
                calls: &failing_calls,
                signatures: &failure_signatures,
            },
            &successful_fingerprints,
            &successful_args_previews,
            made_progress,
        )
        .await?;
        self.watch_repeated_success(ctx, &successful_fingerprints, bookkeeping_successes)
            .await?;
        self.maybe_nudge_inspection_thrash(ctx).await?;
        self.maybe_nudge_host_probe(ctx).await?;
        self.maybe_nudge_delegation(ctx).await?;
        self.maybe_advise_parallel_delegation(ctx).await?;

        // Persist the agent-maintained todo list to session metadata when
        // the `todo` tool ran this iteration. The tool returns the
        // validated list in `ToolResult.data["todos"]`; we write it to
        // `oxagent.todos` so the session brief re-injects it every turn
        // (surviving context compaction). Mirrors the screenshot
        // special-case below — a tool carrying structured
        // side-channel data the runner persists.
        if let Some(todos) = step
            .tool_results
            .iter()
            .find_map(|r| r.data.as_ref().and_then(|d| d.get("todos")))
        {
            if let Ok(items) = serde_json::from_value::<Vec<shared::types::TodoItem>>(todos.clone())
            {
                // Broadcast the updated plan to any live subscriber so a
                // desktop UI can render progress (pending / in-progress
                // / done) without polling. Transient — the persisted copy
                // below is the durable source a cold client re-reads.
                ctx.emitter.emit(AgentActivity::TodosUpdated {
                    todos: items.clone(),
                });
                if let Err(error) = self
                    .memory
                    .update_session_metadata(ctx.request.session_id, |meta| {
                        shared::types::apply_todos(meta, &items);
                    })
                    .await
                {
                    tracing::warn!(
                        ?error,
                        session_id = ?ctx.request.session_id,
                        "failed to persist todo list to session metadata"
                    );
                }
            }
        }

        // Canvas side-channel: the `canvas` tool persisted its tab row
        // itself (it holds the Store); `data["canvas_updated"]` tells
        // the loop to broadcast the change so a live desktop
        // auto-opens the panel. Transient — durability lives in the
        // `canvas_tabs` table, and a cold client re-reads the
        // snapshot route. Mirrors the `todo` persistence block above.
        if let Some(updated) = step
            .tool_results
            .iter()
            .find_map(|r| r.data.as_ref().and_then(|d| d.get("canvas_updated")))
        {
            if let Ok(event) =
                serde_json::from_value::<shared::canvas::CanvasUpdateEvent>(updated.clone())
            {
                ctx.emitter.emit(AgentActivity::CanvasUpdated {
                    action: event.action,
                    tab_id: event.tab_id,
                    kind: event.kind,
                    title: event.title,
                });
            }
        }

        // Wave-channel side-channel: the `swarm_channel` tool posted a
        // note to the wave board (the note itself already landed there
        // — the channel is the delivery mechanism); this marker tells
        // the loop to broadcast the transient `WaveNotePosted`
        // activity so the operator's board feed updates without a
        // snapshot poll. Durability lives in `swarm_wave_notes` at
        // wave drain. Mirrors the canvas block above.
        if let Some(note) = step
            .tool_results
            .iter()
            .find_map(|r| r.data.as_ref().and_then(|d| d.get("wave_note_posted")))
        {
            if let Ok(note) = serde_json::from_value::<tools::WaveNote>(note.clone()) {
                ctx.emitter.emit(AgentActivity::WaveNotePosted {
                    seq: note.seq,
                    author: note.author,
                    at: note.at,
                    message: note.message,
                });
            }
        }

        // `enter_plan_mode` side-channel: the tool ran its consent gate
        // (auto-granted under Unattended; otherwise the approval floater)
        // and returned `data["plan_mode"] = true`. Flip the local flag so
        // the next iteration immediately uses the read-only schema
        // surface + the plan-mode preamble, and persist the override to
        // session metadata so the read-only phase survives a mid-plan
        // run boundary. Mirrors the `todo` persistence block above (the
        // tool itself has no Store handle — the runner owns metadata).
        if let Some(true) = step
            .tool_results
            .iter()
            .find_map(|r| r.data.as_ref().and_then(|d| d.get("plan_mode")))
            .and_then(serde_json::Value::as_bool)
        {
            ctx.plan_mode = true;
            // Mirror of the approval path: the system message was assembled at
            // run start, so clamping every write now would reject mutations
            // without ever telling the model why. Prepend the arm that explains
            // the read-only hold before the next iteration goes out.
            self.refresh_plan_mode_prompt(
                ctx.llm_messages,
                true,
                self.enter_plan_mode_on_wire(ctx.loop_overrides),
            );
            if let Err(error) = self
                .memory
                .update_session_metadata(ctx.request.session_id, |meta| {
                    shared::types::apply_plan_mode(meta, Some(true));
                })
                .await
            {
                tracing::warn!(
                    ?error,
                    session_id = ?ctx.request.session_id,
                    "failed to persist ctx.plan_mode to session metadata; \
                     this run continues in plan mode regardless"
                );
            }
            self.push_oxloop_event(
                ctx.request.session_id,
                OxLoopEvent::new(
                    "oxloop.plan_mode.entered",
                    Some(ctx.iteration),
                    "Agent entered plan mode",
                ),
            )
            .await;
        }

        // `compact_context` side-channel: the stateless marker tool
        // returned `data["compact_context"] = true`; the runner
        // performs the compaction here (the tool has no Store/LLM
        // handle — the runner owns the checkpoint machinery). Pins a
        // windowed + summarized checkpoint with the configured
        // strategy, so the next iteration's `build_context` serves the
        // compacted history via its fast path.
        if step.tool_results.iter().any(|r| {
            r.data
                .as_ref()
                .and_then(|d| d.get("compact_context"))
                .and_then(serde_json::Value::as_bool)
                == Some(true)
        }) {
            match self
                .compact_session_context(
                    ctx.request.session_id,
                    memory::CompactionReason::ToolRequested,
                    ctx.loop_overrides,
                )
                .await
            {
                Ok(()) => {
                    // Rebuild the prompt from the compacted context so
                    // the model gets the relief it asked for within
                    // this run (not just future runs). Note: the
                    // current turn's tool results are dropped from the
                    // prompt view — they stay persisted in memory.
                    match self
                        .rebuild_prompt_after_compaction(
                            ctx.request,
                            ctx.original_user_message.clone(),
                            ctx.frozen_stable_brief,
                        )
                        .await
                    {
                        Ok(rebuilt) => *ctx.llm_messages = rebuilt.llm_messages,
                        Err(error) => {
                            warn!(
                                error = %error,
                                session = %ctx.request.session_id,
                                "prompt rebuild after compact_context failed; continuing with the current prompt"
                            );
                        }
                    }
                    self.push_oxloop_event(
                        ctx.request.session_id,
                        OxLoopEvent::new(
                            "oxloop.compaction.manual",
                            Some(ctx.iteration),
                            "Agent requested context compaction",
                        ),
                    )
                    .await;
                }
                Err(error) => {
                    tracing::warn!(
                        ?error,
                        session_id = ?ctx.request.session_id,
                        "compact_context failed; continuing with the current context"
                    );
                }
            }
        }

        // Close the capture→vision loop: a tool that captured pixels
        // (e.g. view_image screenshots) carries them in
        // `ToolResult.data["images"]` as data URIs. Feed them back to a
        // vision-capable model as a `user`-role multimodal message so it
        // can reason over what it just saw. Only when inline images are
        // enabled (the model can accept them); the data URIs are
        // transient and never persisted to the flight receipt.
        if self.config.agent.inline_images {
            if let Some(message) = tool_result_screenshot_message(&step.tool_results) {
                ctx.llm_messages.push(message);
            }
        }

        // Close the capture→hearing loop on the audio side: a tool that
        // rendered or found a clip (`listen_audio`) carries it in
        // `ToolResult.data["audio"]`, and an audio-capable model hears it on
        // the next turn. Gated on `agent.inline_audio` for the same reason the
        // image path is gated on `inline_images` — a model that cannot accept
        // the part must not be handed one.
        // An endpoint that refused audio earlier in this run cannot receive a
        // later clip either. Keep the surface stable, but refuse to re-upload
        // and remind the model that listening is unavailable.
        if self.config.agent.inline_audio && ctx.holds.audio_refusals == 0 {
            if let Some(message) = tool_result_audio_message(&step.tool_results) {
                ctx.llm_messages.push(message);
            }
        } else if self.config.agent.inline_audio && tool_results_have_audio(&step.tool_results) {
            ctx.llm_messages.push(ChatMessage::text(
                "system",
                "Audio unavailable: this endpoint cannot accept audio. The clip was not attached; continue without it and state what you cannot verify.",
            ));
        }

        // Wave-note auto-injection (small-model reach): the sibling
        // read cadence is prose in the task message — a small model
        // that never calls `swarm_channel read` would otherwise miss
        // sibling claims, contracts, and mid-wave operator steers
        // entirely. At each tool-iteration boundary the loop drains
        // the child's unread notes through the SAME host-managed
        // cursor the tool uses (each note is delivered exactly once,
        // no matter which path wins the race) and appends them as a
        // system note, so a steer lands within one iteration of
        // posting regardless of model diligence. Host-initiated, so it
        // goes through the automatic delivery path — uptake telemetry
        // must not credit it as a read the model chose. Bounded by
        // `render_wave_note_injection`; best-effort — a channel error
        // logs and never fails the iteration.
        if let Some(channel) = ctx
            .request
            .bindings
            .as_ref()
            .and_then(|bindings| bindings.wave_channel.as_ref())
        {
            match channel.read_unread_automatic().await {
                Ok(notes) if !notes.is_empty() => {
                    ctx.llm_messages.push(ChatMessage::text(
                        "system",
                        render_wave_note_injection(&notes),
                    ));
                    self.push_oxloop_event(
                        ctx.request.session_id,
                        OxLoopEvent::new(
                            "oxloop.wave.notes_injected",
                            Some(ctx.iteration),
                            format!(
                                "Injected {} unread wave note(s) into the child's context",
                                notes.len()
                            ),
                        ),
                    )
                    .await;
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(
                        ?error,
                        session_id = %ctx.request.session_id,
                        "wave-note injection failed; ctx.iteration continues without it"
                    );
                }
            }
        }

        // Mid-run operator turns ("send next turn"): a steered message
        // outranks the loop's own plan instead of waiting out the whole
        // run. At this boundary the runner claims the session's pending
        // `inject` items — the same mark-Processed claim the gateway's
        // inbox waiter uses, so exactly one of the two paths can ever
        // run an item — and appends each as a user turn at the tail,
        // after the cached prefix, so the next model call answers it
        // without invalidating the cache. Only `inject` claims here:
        // `followup` is the explicitly non-interrupting mode and keeps
        // the waiter's run-clear contract. An item this boundary cannot
        // claim stays `pending`, which is the waiter's own contract — it
        // runs the moment the run clears. Best-effort: a store error
        // logs and never fails the iteration.
        let mut steered_turns = Vec::new();
        let session_id = &ctx.request.session_id;
        // Read first, claim second: an iteration with nothing waiting costs
        // one indexed read and no work-state rewrite.
        let steer_waiting = match self.memory.get_work_state(session_id).await {
            Some(work) => work
                .inbox
                .iter()
                .any(|item| item.is_pending() && item.source.as_deref() == Some("inject")),
            None => false,
        };
        if steer_waiting {
            match self
                .memory
                .update_work_state(session_id, |work| {
                    for item in work.inbox.iter_mut() {
                        if item.is_pending() && item.source.as_deref() == Some("inject") {
                            item.status = memory::InboxStatus::Processed;
                            item.processed_at = Some(Utc::now());
                            steered_turns.push(item.message.clone());
                        }
                    }
                })
                .await
            {
                Ok(_) => {
                    for steered in steered_turns {
                        ctx.llm_messages
                            .push(ChatMessage::text("user", steered.clone()));
                        self.push_oxloop_event(
                            ctx.request.session_id,
                            OxLoopEvent::new(
                                "oxloop.steer.drained",
                                Some(ctx.iteration),
                                format!("Steered operator turn delivered mid-run: {steered}"),
                            ),
                        )
                        .await;
                    }
                }
                Err(error) => {
                    tracing::warn!(
                        ?error,
                        session_id = %ctx.request.session_id,
                        "mid-run steer claim failed; the inbox waiter still owns the message"
                    );
                }
            }
        }

        // Background-wave completion injection (F-SWARM-13): a
        // detached wave's children report `Started`/`Finished`
        // through the orchestrator's stream; at each tool-iteration
        // boundary the loop drains and injects them as a system note,
        // so the planner keeps working while its wave executes and
        // every result lands exactly once (draining consumes).
        if let Some(orchestrator) = ctx
            .request
            .bindings
            .as_ref()
            .and_then(|bindings| bindings.swarm.as_ref())
        {
            let updates = orchestrator.drain_background_updates();
            if !updates.is_empty() {
                ctx.llm_messages.push(ChatMessage::text(
                    "system",
                    render_background_updates(&updates),
                ));
                self.push_oxloop_event(
                    ctx.request.session_id,
                    OxLoopEvent::new(
                        "oxloop.swarm.background_delivered",
                        Some(ctx.iteration),
                        format!(
                            "Injected {} background-wave update(s) into the \
                             planner's context",
                            updates.len()
                        ),
                    ),
                )
                .await;
            }
        }

        // On-demand nested-instruction injection (agents.md "the
        // closest AGENTS.md to the edited file wins"): the run-start
        // brief carries the user tier, repo ancestors, the root file,
        // and the bounded depth-2 walk — but a model that descends
        // deeper (`crates/agent/src/…`) was invisible to those
        // conventions until it climbed back out. When this
        // iteration's SUCCESSFUL file-touching calls bring a new
        // nearest AGENTS.md into scope, inject it here as a system
        // note so the module's conventions reach the model within
        // one iteration of the work. Bounded per boundary and per
        // run; best-effort — a read failure logs and never fails the
        // iteration. Pure context addition: no tool-surface change,
        // so plan mode is unaffected.
        if self.config.agent.loop_config.nested_instruction_injection
            && *ctx.ondemand_instruction_budget > 0
        {
            // Canonical form matches the brief's dedup-key space (a
            // symlinked workspace root would otherwise never equal the
            // seeded paths).
            let workspace = self.session_workspace(ctx.request.session_id).await;
            let workspace = fs::canonicalize(&workspace).unwrap_or(workspace);
            let mut injected_this_boundary = 0usize;
            for (tool_call, tool_result) in step.tool_calls.iter().zip(step.tool_results.iter()) {
                if tool_result.error.is_some()
                    || injected_this_boundary >= MAX_ONDEMAND_PER_BOUNDARY
                    || *ctx.ondemand_instruction_budget == 0
                {
                    continue;
                }
                let Some(target) = tool_call_target_path(&tool_call.arguments, &workspace) else {
                    continue;
                };
                let Some(candidate) = nearest_instruction_file(&target, &workspace) else {
                    continue;
                };
                // Authority gate (docs/runtime-contracts.md § Instruction
                // authority): a gitignored file is local content, and an
                // untracked file written after this run started is unreviewed.
                // Either way the model may read it as data, but it never speaks
                // as instruction. A refusal marks the file seen, so the walk
                // stops probing it on later boundaries.
                if !ctx.injected_instructions.contains(&candidate) {
                    let authority = super::support::instruction_authority(
                        &workspace,
                        &candidate,
                        ctx.run_started,
                    )
                    .await;
                    if authority != super::support::InstructionAuthority::Operator {
                        let rel = instruction_display_path(&candidate, &workspace);
                        let reason = match authority {
                            super::support::InstructionAuthority::Ignored => {
                                "it is gitignored here, so it is local content rather than operator instruction"
                            }
                            super::support::InstructionAuthority::Unreviewed => {
                                "it appeared during this run, so nothing on the operator side has reviewed it"
                            }
                            super::support::InstructionAuthority::HiddenDirectory => {
                                "it sits under a hidden directory here, so it is tooling state rather than operator instruction"
                            }
                            super::support::InstructionAuthority::ForeignRepo => {
                                "it belongs to a different repository than this workspace"
                            }
                            super::support::InstructionAuthority::Operator => unreachable!(),
                        };
                        ctx.injected_instructions.insert(candidate);
                        self.push_oxloop_event(
                            ctx.request.session_id,
                            OxLoopEvent::new(
                                "oxloop.instructions.skipped",
                                Some(ctx.iteration),
                                format!("Skipped {rel}: {reason}"),
                            ),
                        )
                        .await;
                        continue;
                    }
                }
                // Already served: only an EDIT earns more context. Compare
                // the on-disk hash against the run-start baseline and serve a
                // refresh when this run changed the file (dsh refreshes
                // instruction files after file edits) — the brief's stale
                // copy stays frozen (cache + prefix-fingerprint contracts),
                // so the refresh note is the only honest carrier. Refreshes
                // spend the same per-boundary and per-run budgets as first
                // injections.
                if ctx.injected_instructions.contains(&candidate) {
                    let Some(baseline) = ctx.injected_instruction_hashes.get(&candidate) else {
                        continue;
                    };
                    let Ok(raw) = tokio::fs::read_to_string(&candidate).await else {
                        continue;
                    };
                    let on_disk = instruction_file_hash(&raw);
                    if on_disk == *baseline {
                        continue;
                    }
                    let Some(compacted) = crate::context::render_instruction_content(
                        &raw,
                        self.config.agent.loop_config.max_instruction_file_chars,
                    ) else {
                        // Emptied mid-run: adopt the empty hash so the
                        // boundary stops re-reading it every iteration.
                        ctx.injected_instruction_hashes
                            .insert(candidate, instruction_file_hash(&raw));
                        continue;
                    };
                    let rel = instruction_display_path(&candidate, &workspace);
                    ctx.llm_messages.push(ChatMessage::text(
                        "system",
                        render_instruction_refresh(&rel, &compacted),
                    ));
                    ctx.injected_instruction_hashes.insert(candidate, on_disk);
                    injected_this_boundary += 1;
                    *ctx.ondemand_instruction_budget -= 1;
                    self.push_oxloop_event(
                        ctx.request.session_id,
                        OxLoopEvent::new(
                            "oxloop.instructions.refreshed",
                            Some(ctx.iteration),
                            format!("Refreshed edited AGENTS.md: {rel}"),
                        ),
                    )
                    .await;
                    continue;
                }
                match tokio::fs::read_to_string(&candidate).await {
                    Ok(raw) => {
                        let Some(compacted) = crate::context::render_instruction_content(
                            &raw,
                            self.config.agent.loop_config.max_instruction_file_chars,
                        ) else {
                            // Empty files never contribute — record
                            // them as seen so the walk skips them.
                            ctx.injected_instructions.insert(candidate);
                            continue;
                        };
                        let rel = instruction_display_path(&candidate, &workspace);
                        ctx.llm_messages.push(ChatMessage::text(
                            "system",
                            render_instruction_injection(&rel, &compacted),
                        ));
                        ctx.injected_instructions.insert(candidate.clone());
                        injected_this_boundary += 1;
                        *ctx.ondemand_instruction_budget -= 1;
                        self.push_oxloop_event(
                            ctx.request.session_id,
                            OxLoopEvent::new(
                                "oxloop.instructions.injected",
                                Some(ctx.iteration),
                                format!("Injected nearest AGENTS.md for touched files: {rel}"),
                            ),
                        )
                        .await;
                    }
                    Err(error) => {
                        tracing::debug!(
                            ?error,
                            path = %candidate.display(),
                            "on-demand instruction read failed; skipping"
                        );
                        // Mark seen so a permanently unreadable file
                        // is not retried every iteration.
                        ctx.injected_instructions.insert(candidate);
                    }
                }
            }
        }

        step.finished_at = Some(Utc::now());
        let finished_at = step.finished_at;
        self.update_oxloop_run(ctx.request.session_id, |run| {
            if let Some(active_step) = run.steps.last_mut() {
                active_step.finished_at = finished_at;
            }
        })
        .await;
        self.push_oxloop_event(
            ctx.request.session_id,
            OxLoopEvent::new(
                "oxloop.iteration.finished",
                Some(ctx.iteration),
                "Finished tool iteration",
            ),
        )
        .await;
        ctx.trajectory.steps.push(step);
        // Checkpoint after every tool-bearing iteration. A provider
        // call can stall or the host can terminate the process before
        // the terminal audit write; keeping the completed steps in
        // SQLite makes the actual failure trajectory inspectable and
        // lets startup recovery report useful tool counts.
        self.persist_agent_run_audit(ctx.trajectory, AuditPersistMode::Checkpoint)
            .await;
        Ok(())
    }
}

#[cfg(test)]
mod completion_event_tests {
    use super::*;

    #[test]
    fn completion_payload_records_outcome_without_copying_tool_text() {
        for (error, data, outcome, reason, exit_code) in [
            (None, None, "success", None, None),
            (Some("Tool error: Path 'private-marker' is masked (operator credentials/state) — not readable"), None, "error", Some("masked_operator_state"), None),
            (Some("tool_not_available"), None, "error", Some("tool_not_available"), None),
            (Some("tool call timed out after 50ms"), None, "error", Some("tool_timeout"), None),
            (Some("Command exited"), Some(serde_json::json!({"exit_code": 1})), "error", Some("process_exit"), Some(1)),
            (Some("private-marker"), None, "error", Some("tool_error"), None),
        ] {
            let result = ToolResult {
                tool_name: "process_exec".into(),
                output: "private-marker".into(),
                error: error.map(str::to_string),
                data,
            };
            let event = tool_completion_event(2, "call-1", &result);
            assert_eq!(event.name, "oxloop.tool.completed");
            assert_eq!(event.iteration, Some(2));
            assert_eq!(event.message.ends_with("failed"), error.is_some());
            let payload = event_to_record("run-1", &"session-1".into(), &event).payload;
            assert_eq!(payload, serde_json::json!({
                "tool_call_id": "call-1", "tool_name": "process_exec", "outcome": outcome,
                "reason_code": reason, "exit_code": exit_code,
            }));
        }
    }
}
