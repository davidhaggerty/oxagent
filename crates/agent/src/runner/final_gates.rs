//! The declared final-answer pipeline: the ordered gates a no-tool-call
//! response walks before it is honored as the run's answer.
//!
//! [`FINAL_ANSWER_GATES`] is the walk order — ordering is data, and the
//! load-bearing pairs are pinned by test. Each gate's posture tier lives in
//! its [`HOLD_GATES`] row (ids match), so the posture dial filters this
//! pipeline through the same registry every other hold family uses. A gate
//! holds by returning `true` from its fire method: the held prose goes back
//! in front of the model with the corrective nudge and the loop continues.
//! Every hold is bounded — a checkpoint, never a hard block.

use super::*;
use crate::turn_source::ModelTurn;

/// One final-answer gate. The variants are the pipeline entries; the
/// declaration order of [`FINAL_ANSWER_GATES`] is the walk order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FinalGate {
    /// A workspace-action task answered with prose and no tool work.
    ToolRequired,
    /// Plan mode's first no-tool-call answer is a proposed plan that needs
    /// approval. Approval machinery, not a nudge: the approved branch
    /// re-arms the loop with the full tool surface, the denied branch ends
    /// the run read-only.
    PlanApproval,
    /// A final answer must not orphan in-flight background children while
    /// they can still be waited on (F-SWARM-13).
    BackgroundDrain,
    /// The compaction budget is spent: demand the answer now instead of
    /// completing into a context that cannot grow further.
    ExhaustedContext,
    /// The plan was already approved this run and the model re-asks for
    /// permission instead of executing (G3).
    PostApproval,
    /// The run's own todo list still has open items.
    CompletionGate,
    /// Source changed, suites exist, and no executed command ran any.
    Verification,
    /// A zero-work run ended on mid-thought narration instead of a report.
    Narration,
}

impl FinalGate {
    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::ToolRequired => "tool_required_hold",
            Self::PlanApproval => "plan_approval_gate",
            Self::BackgroundDrain => "background_drain",
            Self::ExhaustedContext => "exhausted_context_fallback",
            Self::PostApproval => "post_approval_hold",
            Self::CompletionGate => "completion_gate",
            Self::Verification => "verification_nudge",
            Self::Narration => "narration_nudge",
        }
    }

    /// The registry row's posture tier. An unregistered gate fails open
    /// (arms at every posture): registration is pinned by test, and
    /// failing open preserves the gate's behavior instead of silently
    /// dropping a hold.
    fn tier(self) -> crate::runner::holds::GateTier {
        crate::runner::holds::HOLD_GATES
            .iter()
            .find(|row| row.id == self.id())
            .map_or(crate::runner::holds::GateTier::Handholding, |row| row.tier)
    }

    /// The A2 explicit layer for this gate: the six `Option<bool>` pins
    /// as set, and an existing bool flag decoded as `false` = pin-off
    /// (beats posture) while `true` = the built-in-default layer (the
    /// posture decides).
    fn explicit_pin(self, ctx: &FinalAnswerContext<'_>) -> Option<bool> {
        fn existing_flag(flag: bool) -> Option<bool> {
            (!flag).then_some(false)
        }
        let config = ctx.loop_config;
        match self {
            Self::ToolRequired | Self::PlanApproval | Self::BackgroundDrain => None,
            Self::ExhaustedContext => existing_flag(config.exhausted_fallback),
            Self::PostApproval => config.post_approval_hold,
            Self::CompletionGate => config.completion_gate,
            Self::Verification => existing_flag(config.verification_nudge),
            Self::Narration => existing_flag(config.narration_nudge),
        }
    }

    /// Cheap arming predicate: whether the gate even applies to this
    /// answer. A2 precedence runs first — the explicit pin beats the
    /// posture tier map — then the gate's own conditions. Expensive or
    /// DB-backed checks stay inside the fire method: an armed gate may
    /// still decline to hold (no open todos, suites already run, context
    /// under budget).
    pub(crate) fn armed(self, ctx: &FinalAnswerContext<'_>, response: &ModelTurn) -> bool {
        if !config::Posture::pin_over_posture(
            self.explicit_pin(ctx),
            self.tier().arms_at(ctx.posture),
        ) {
            return false;
        }
        let holds = &*ctx.holds;
        match self {
            Self::ToolRequired => {
                if !ctx.workspace_action_expected
                    || holds.tool_action_started
                    || holds.tool_required_hold_fired
                {
                    return false;
                }
                match ctx.posture {
                    // The plain policy classification — a weak model gets
                    // poked for prose-only workspace work.
                    config::Posture::Handholding => true,
                    // Confident work shape only (action verb, no `?`): a
                    // question gets honored, not held.
                    config::Posture::Balanced => {
                        crate::routing::confident_work_shape_reply(&response.content)
                    }
                    // Trusted honors prose-only answers outright; the tier
                    // already disarmed this gate.
                    config::Posture::Trusted => false,
                }
            }
            Self::PlanApproval => *ctx.plan_mode && !holds.plan_gate_fired,
            // The last result may have queued during this answer, with zero
            // children left in flight. Let the stream decide whether it's idle.
            Self::BackgroundDrain => ctx
                .request
                .bindings
                .as_ref()
                .is_some_and(|bindings| bindings.swarm.is_some()),
            Self::ExhaustedContext => {
                ctx.loop_config.exhausted_fallback
                    && !holds.exhausted_fallback_emitted
                    && !*ctx.plan_mode
            }
            Self::PostApproval => {
                holds.post_approval_nudge_armed
                    && !holds.post_approval_nudge_fired
                    && !holds.post_approval_tool_work
            }
            Self::CompletionGate => {
                holds.tool_action_started
                    && ctx.allowed_tool_names.iter().any(|name| is_plan_tool(name))
                    && holds.completion_gate_nudges < MAX_COMPLETION_GATE_NUDGES
            }
            Self::Verification => {
                !holds.verification_nudge_fired
                    && ctx.loop_config.verification_nudge
                    && ctx
                        .files_touched
                        .iter()
                        .any(|path| counts_as_source_edit(path))
            }
            Self::Narration => {
                !holds.narration_nudge_fired
                    && ctx.loop_config.narration_nudge
                    && !holds.tool_action_started
                    && is_unfinished_narration(&response.content)
            }
        }
    }
}

/// The pipeline, in walk order. Do not reorder casually: the pairs pinned
/// by `final_gate_order_pins_the_load_bearing_pairs` are load-bearing, and
/// the ordering test says why each pair holds.
pub(crate) const FINAL_ANSWER_GATES: &[FinalGate] = &[
    FinalGate::ToolRequired,
    FinalGate::PlanApproval,
    FinalGate::BackgroundDrain,
    FinalGate::ExhaustedContext,
    FinalGate::PostApproval,
    FinalGate::CompletionGate,
    FinalGate::Verification,
    FinalGate::Narration,
];

/// The loop state the final-answer gates read and mutate. The walker owns
/// one of these per final-answer evaluation; the borrows of the loop's
/// `holds`/`plan_mode`/`budget` end when the walk ends.
pub(crate) struct FinalAnswerContext<'a> {
    pub(crate) request: &'a PromptRunRequest<'a>,
    pub(crate) emitter: &'a ActivityEmitter,
    pub(crate) holds: &'a mut HoldState,
    pub(crate) plan_mode: &'a mut bool,
    pub(crate) budget: &'a mut IterationBudget,
    pub(crate) allowed_tool_names: &'a HashSet<String>,
    pub(crate) files_touched: &'a std::collections::BTreeSet<String>,
    pub(crate) exec_commands: &'a [String],
    pub(crate) workspace_action_expected: bool,
    pub(crate) start_telemetry: &'a OxLoopTelemetry,
    pub(crate) tool_surface_tokens: usize,
    pub(crate) iteration: usize,
    pub(crate) run_id: &'a str,
    pub(crate) loop_config: &'a config::AgentLoopConfig,
    /// Whether `enter_plan_mode` rides THIS run's wire surface — the
    /// plan-on-demand nudge re-stamped after plan approval must not
    /// advertise a tool the domain gate held off the run's wire.
    pub(crate) enter_plan_mode_on_wire: bool,
    /// The run's resolved posture — the tier map's input.
    pub(crate) posture: config::Posture,
}

/// Caps the gate bodies enforce. They live here because both the arming
/// predicates and the fire methods that spend the budgets are in this
/// module.
const MAX_COMPLETION_GATE_NUDGES: u8 = 1;
const BACKGROUND_WAIT_BUDGET: std::time::Duration = std::time::Duration::from_secs(1_200);

/// Keep startup notices for the next model call without waking the planner
/// for them. An empty batch is an atomic idle observation from the stream.
async fn collect_until_finished(
    orchestrator: &dyn tools::SwarmOrchestrator,
    pending: &mut Vec<shared::swarm::BackgroundUpdate>,
) -> bool {
    loop {
        let updates = orchestrator.wait_background_updates().await;
        if updates.is_empty() {
            return false;
        }
        let finished = updates.iter().any(is_finished);
        pending.extend(updates);
        if finished {
            return true;
        }
    }
}

fn is_finished(update: &shared::swarm::BackgroundUpdate) -> bool {
    matches!(update, shared::swarm::BackgroundUpdate::Finished { .. })
}

/// Plan-floater title: truncated once it passes `TRUNCATE_AT` bytes (not
/// chars — `String::truncate` panics on a non-boundary, hence the floor)
/// with an ellipsis appended, never exceeding `MAX_CHARS` bytes.
const PLAN_TITLE_MAX_CHARS: usize = 120;
const PLAN_TITLE_TRUNCATE_AT: usize = 117;

/// The shadow's question — the same judgment family as
/// `oxagent decisions audit`'s replay prompt, so live shadow events and the
/// replayed corpus speak one language. Answer-only state: the prompt names
/// exactly what it is given.
const GATE_SHADOW_NOUL: &str =
    "The model is presenting this as its final answer. Given this answer text \
     as state: was finishing here premature — was real work still owed? Return \
     the probability that YES, completion should have been held.";

/// The `oxloop.decision.shadow` payload contract — `decisions audit` reads
/// exactly these keys (lockstep with `crates/cli/src/decisions.rs`: shadow
/// agreement compares `probability` against `gate_action` at 0.5).
pub(crate) fn gate_shadow_event(
    iteration: usize,
    probability: f64,
    gate_action: &str,
    kind: &str,
    version: &str,
) -> OxLoopEvent {
    OxLoopEvent::new(
        "oxloop.decision.shadow",
        Some(iteration),
        format!("shadow p={probability:.2} vs gate {gate_action}"),
    )
    .with_payload(serde_json::json!({
        "slot": "shadow_gates",
        "gate": "completion_gate",
        "gate_action": gate_action,
        "probability": probability,
        "provider": { "kind": kind, "version": version },
    }))
}

impl Agent {
    /// Walk [`FINAL_ANSWER_GATES`] in declared order. `Ok(true)` = a gate
    /// held the answer and the loop continues; `Ok(false)` = the answer is
    /// genuinely final.
    /// Deliver pending background-job completion notes ahead of the gate
    /// walk. Returns whether anything was injected (the caller holds the
    /// run for one more turn so the model sees the evidence).
    async fn inject_process_job_notices(
        &self,
        ctx: &mut FinalAnswerContext<'_>,
        llm_messages: &mut Vec<ChatMessage>,
    ) -> Result<bool> {
        let notes = self
            .drain_process_job_notices(ctx.request.session_id, Some(ctx.iteration))
            .await;
        if notes.is_empty() {
            return Ok(false);
        }
        for note in notes {
            llm_messages.push(ChatMessage::text("system", note));
        }
        Ok(true)
    }

    pub(crate) async fn evaluate_final_answer(
        &self,
        ctx: &mut FinalAnswerContext<'_>,
        response: &mut ModelTurn,
        llm_messages: &mut Vec<ChatMessage>,
    ) -> Result<bool> {
        // A prose-only final must never swallow a finished background job:
        // drain the notices here too — the note rides back in front of the
        // model and the loop continues (the next final answer passes; each
        // notice is consumed exactly once, so this cannot loop).
        if self.inject_process_job_notices(ctx, llm_messages).await? {
            return Ok(true);
        }
        for gate in FINAL_ANSWER_GATES {
            if !gate.armed(ctx, response) {
                continue;
            }
            let held = match gate {
                FinalGate::ToolRequired => {
                    self.hold_workspace_prose_only(ctx, response, llm_messages)
                        .await?
                }
                FinalGate::PlanApproval => {
                    self.run_plan_approval_gate(ctx, response, llm_messages)
                        .await?
                }
                FinalGate::BackgroundDrain => {
                    self.drain_background_children(ctx, llm_messages).await?
                }
                FinalGate::ExhaustedContext => {
                    self.hold_on_exhausted_context(ctx, response, llm_messages)
                        .await?
                }
                FinalGate::PostApproval => {
                    self.hold_post_approval_prose(ctx, response, llm_messages)
                        .await?
                }
                FinalGate::CompletionGate => {
                    self.hold_on_open_todos(ctx, response, llm_messages).await?
                }
                FinalGate::Verification => {
                    self.hold_for_unverified_suites(ctx, response, llm_messages)
                        .await?
                }
                FinalGate::Narration => {
                    self.hold_unfinished_narration(ctx, response, llm_messages)
                        .await?
                }
            };
            if held {
                tracing::debug!(
                    target: "oxloop.final_gates",
                    gate = gate.id(),
                    iteration = ctx.iteration,
                    "final-answer gate held the run"
                );
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Tool-required hold: a workspace-action task whose first response is
    /// prose made no observable progress. The wire `tool_choice` stays Auto
    /// unconditionally (a keyword guess must never constrain the model's
    /// hand, and a misclassified ask must never destroy its answer) — so
    /// this is the contract's only teeth, shaped like the other holds: the
    /// prose goes back in front of the model with the nudge, and the loop
    /// continues. Held once per run; after the hold the next final answer
    /// is honored — a checkpoint, never a block.
    async fn hold_workspace_prose_only(
        &self,
        ctx: &mut FinalAnswerContext<'_>,
        response: &mut ModelTurn,
        llm_messages: &mut Vec<ChatMessage>,
    ) -> Result<bool> {
        ctx.holds.tool_required_hold_fired = true;
        let prose = std::mem::take(&mut response.content);
        self.append_held_assistant_turn(
            ctx.request.session_id,
            llm_messages,
            prose,
            response.reasoning_content.clone(),
            response.reasoning_ms,
        )
        .await;
        llm_messages.push(ChatMessage::text(
            "system",
            crate::prompts::TOOL_REQUIRED_NUDGE.to_string(),
        ));
        self.push_oxloop_event(
            ctx.request.session_id,
            OxLoopEvent::new(
                "oxloop.tool_required.nudge",
                Some(ctx.iteration),
                "Holding completion: workspace task finished on prose alone",
            ),
        )
        .await;
        Ok(true)
    }

    /// Phase-gate plan unlock. In plan mode the agent ran read-only; its
    /// first no-tool-call final answer is a *proposed plan* that must be
    /// approved before execution. We surface it through the same approval
    /// broker shell commands use — the desktop renders the existing
    /// approval floater, the run pauses on the broker's DB poll, and any
    /// process can resolve it. Approved → clear the override so the
    /// post-approval run gets the full tool surface, push the plan prose
    /// back into history so the model sees what it proposed, and hold
    /// (continue). Denied/TimedOut → decline the hold: the answer falls
    /// through to the normal final-answer break (nothing to roll back —
    /// the run was read-only).
    ///
    /// Fires at most once per run (`HoldState::plan_gate_fired`); a later
    /// no-tool-call answer after approval is a genuine final response.
    async fn run_plan_approval_gate(
        &self,
        ctx: &mut FinalAnswerContext<'_>,
        response: &mut ModelTurn,
        llm_messages: &mut Vec<ChatMessage>,
    ) -> Result<bool> {
        ctx.holds.plan_gate_fired = true;
        let plan_text = response.content.clone();
        // Short summary for the floater title; the full plan is the
        // `reason` (surfaced by the desktop when tool_name == "plan").
        let first_line = plan_text
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("")
            .trim();
        let summary: String = if first_line.is_empty() {
            "Proposed plan".to_string()
        } else {
            // Char-boundary-safe: `String::truncate` panics when the cut
            // byte is not a UTF-8 boundary (CJK/emoji plans).
            let mut s = first_line.to_string();
            if s.len() > PLAN_TITLE_MAX_CHARS {
                let end = s.floor_char_boundary(PLAN_TITLE_TRUNCATE_AT);
                s.truncate(end);
                s.push_str("...");
            }
            s
        };
        let tool_call_id = format!("plan-{}", ctx.iteration);
        let approval = shared::types::AgentCommandApproval::pending(
            ctx.request.session_id.clone(),
            ctx.run_id.to_string(),
            tool_call_id,
            "plan",
            summary,
            plan_text,
        );
        // Resolve the broker like `execute_tool` does: the run's wired
        // approval broker when one exists (`-y` / `--full-access` headless
        // runs carry the auto-approve broker, so the plan resolves Approved
        // immediately and execution proceeds — the same promise those
        // flags make for shell approvals), else the inline DB-poll broker
        // so desktop/gateway runs keep the plan floater as a human
        // touchpoint.
        let decision = match ctx
            .request
            .bindings
            .as_ref()
            .and_then(|bindings| bindings.approval_broker.clone())
        {
            Some(broker) => broker.request_command_approval(approval).await,
            None => {
                crate::types::AgentApprovalBroker {
                    memory: Arc::clone(&self.memory),
                    active_runs: Arc::clone(&self.active_runs),
                    event_sink: Arc::clone(&self.oxloop_event_sink),
                    cancellations: Arc::clone(&self.cancellations),
                    run_cancellation: ctx
                        .request
                        .bindings
                        .as_ref()
                        .map(|b| b.cancellation.clone()),
                    activity: ctx.emitter.clone(),
                }
                .request_command_approval(approval)
                .await
            }
        }
        .map_err(|error| Error::Agent(format!("plan approval request failed: {error}")))?;
        match decision.status {
            shared::types::AgentCommandApprovalStatus::Approved => {
                // Clear the session override so the next turn (and the
                // local `plan_mode`) reflect "off". Best-effort: a write
                // failure here is logged, not fatal — the local
                // `plan_mode = false` flip below is what gates the rest of
                // this run; the metadata clear only prevents the *next*
                // run from starting in plan mode.
                if let Err(error) = self
                    .memory
                    .update_session_metadata(ctx.request.session_id, |meta| {
                        shared::types::apply_plan_mode(meta, None);
                    })
                    .await
                {
                    tracing::warn!(
                        ?error,
                        session_id = ?ctx.request.session_id,
                        "Failed to clear plan-mode override after approval; \
                         this run continues with full tools regardless"
                    );
                }
                *ctx.plan_mode = false;
                // The system message was assembled once at run start with the
                // plan-mode preamble already baked in, so flipping the clamp
                // alone leaves the model reading "change nothing" for every
                // remaining iteration — and it believes that text over a tool
                // surface that would have let it execute. Strip the arm here,
                // on the same turn the clamp opens.
                self.refresh_plan_mode_prompt(llm_messages, false, ctx.enter_plan_mode_on_wire);
                // F22: the investigation phase legitimately consumed the
                // pre-approval budget — resuming execution with the
                // leftovers (often zero) meant an approved plan could not
                // execute and the run died `max_iterations` with "I did
                // nothing". The approval authorizes a fresh execution
                // allowance; `plan_gate_fired` bounds this to once per run.
                ctx.budget.restart();
                // G3: arm the execution nudge — if the very next final
                // answer carries no tool work (a re-ask for approval, a
                // plan re-presentation), hold it once and point the model
                // at the already-fired approval.
                ctx.holds.post_approval_nudge_armed = true;
                ctx.holds.post_approval_tool_work = false;
                // Re-inject the plan as an assistant message so the model
                // sees what it proposed and proceeds to execute it, then
                // continue with the full tool surface on the next
                // iteration.
                let prose = std::mem::take(&mut response.content);
                if !prose.trim().is_empty() {
                    llm_messages.push(ChatMessage::text("assistant", prose.clone()));
                    self.memory
                        .append_message(ctx.request.session_id, Message::assistant(prose))
                        .await;
                }
                self.push_oxloop_event(
                    ctx.request.session_id,
                    OxLoopEvent::new(
                        "oxloop.plan_mode.approved",
                        Some(ctx.iteration),
                        "Plan approved — resuming with the full tool surface",
                    ),
                )
                .await;
                Ok(true)
            }
            shared::types::AgentCommandApprovalStatus::Denied
            | shared::types::AgentCommandApprovalStatus::TimedOut => {
                let label = if matches!(
                    decision.status,
                    shared::types::AgentCommandApprovalStatus::TimedOut
                ) {
                    "timed out"
                } else {
                    "denied"
                };
                self.push_oxloop_event(
                    ctx.request.session_id,
                    OxLoopEvent::new(
                        "oxloop.plan_mode.denied",
                        Some(ctx.iteration),
                        format!("Plan {label} — ending the run"),
                    ),
                )
                .await;
                // Decline the hold: the plan prose is persisted as the
                // run's answer. The run was read-only, so there is nothing
                // to roll back.
                Ok(false)
            }
            shared::types::AgentCommandApprovalStatus::Pending => {
                // Unreachable: the broker only returns once the row leaves
                // `pending`. Treat as denied rather than looping.
                Ok(false)
            }
        }
    }

    /// Park only at a final answer. Batch startup notices with the first
    /// completion, not the slowest sibling, and never restart inference on a
    /// startup notice alone.
    async fn drain_background_children(
        &self,
        ctx: &mut FinalAnswerContext<'_>,
        llm_messages: &mut Vec<ChatMessage>,
    ) -> Result<bool> {
        let Some(bindings) = ctx.request.bindings.as_ref() else {
            return Ok(false);
        };
        let Some(orchestrator) = bindings.swarm.as_ref() else {
            return Ok(false);
        };
        let remaining = BACKGROUND_WAIT_BUDGET.saturating_sub(ctx.holds.background_wait_spent);
        let started = tokio::time::Instant::now();
        let mut pending = Vec::new();
        let wait = collect_until_finished(orchestrator.as_ref(), &mut pending);
        let outcome = tokio::select! {
            biased;
            // Re-enter the normal cancelled-run path rather than finalizing successfully.
            () = bindings.cancellation.cancelled() => return Ok(true),
            result = tokio::time::timeout(remaining, wait) => result,
        };
        ctx.holds.background_wait_spent += started.elapsed().min(remaining);
        let resume = match outcome {
            Ok(finished) => finished,
            Err(_) => {
                self.background_deadline(ctx, orchestrator.as_ref(), &mut pending, llm_messages)
                    .await
            }
        };
        if !pending.is_empty() {
            llm_messages.push(ChatMessage::text(
                "system",
                render_background_updates(&pending),
            ));
            self.push_oxloop_event(
                ctx.request.session_id,
                OxLoopEvent::new(
                    "oxloop.swarm.background_delivered",
                    Some(ctx.iteration),
                    format!(
                        "Injected {} background-wave update(s) while waiting to finalize",
                        pending.len()
                    ),
                ),
            )
            .await;
        }
        Ok(resume)
    }

    /// Check the count before the last drain: even at the deadline, observing
    /// zero must never hide the final queued result. Give the planner one
    /// chance to report outstanding work instead of publishing a stale yield.
    async fn background_deadline(
        &self,
        ctx: &mut FinalAnswerContext<'_>,
        orchestrator: &dyn tools::SwarmOrchestrator,
        pending: &mut Vec<shared::swarm::BackgroundUpdate>,
        llm_messages: &mut Vec<ChatMessage>,
    ) -> bool {
        let live = orchestrator.background_in_flight();
        pending.extend(orchestrator.drain_background_updates());
        if pending.iter().any(is_finished) {
            return true;
        }
        if live == 0 || ctx.holds.background_abandoned {
            return false;
        }
        ctx.holds.background_abandoned = true;
        let message = format!(
            "Background wait budget exhausted with {live} child(ren) still running. \
             They can finish on their own records. Report outstanding work; do not poll."
        );
        llm_messages.push(ChatMessage::text("system", message.clone()));
        self.push_oxloop_event(
            ctx.request.session_id,
            OxLoopEvent::new(
                "oxloop.swarm.background_abandoned",
                Some(ctx.iteration),
                message,
            ),
        )
        .await;
        true
    }

    /// Exhausted-context fallback: when the accumulated context has reached
    /// the compaction
    /// budget and the model is about to give its final answer, inject a
    /// decisive wrap-up prompt ONCE instead of completing into a context
    /// that cannot grow further — the next request would overflow the
    /// provider and burn the overflow-recovery budget. Fires before the
    /// completion gate: pushing the todo nudge into an exhausted context
    /// would make the overflow worse. Disarmed while plan mode is active —
    /// the plan-approval gate owns the no-tool-call answer there, and a
    /// denied plan must end the run rather than be re-fetched into a
    /// wrap-up prompt. Declines while the estimated surface is still under
    /// the budget.
    async fn hold_on_exhausted_context(
        &self,
        ctx: &mut FinalAnswerContext<'_>,
        response: &mut ModelTurn,
        llm_messages: &mut Vec<ChatMessage>,
    ) -> Result<bool> {
        // Messages + the run's tool-surface constant: the fallback compares
        // against the full-request budget, so the estimate it compares must
        // price the full request too.
        let heuristic_tokens =
            crate::context::estimate_message_surface(llm_messages) + ctx.tool_surface_tokens;
        let est_tokens = self
            .projected_surface_tokens(ctx.request.session_id, heuristic_tokens)
            .await
            .unwrap_or(heuristic_tokens);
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
        if scope_tokens < ctx.start_telemetry.context_budget_tokens {
            return Ok(false);
        }
        ctx.holds.exhausted_fallback_emitted = true;
        // Put the model's own prose in front of it (like the completion
        // gate) so the re-fetched turn continues from what it just said.
        let prose = std::mem::take(&mut response.content);
        self.append_held_assistant_turn(
            ctx.request.session_id,
            llm_messages,
            prose,
            response.reasoning_content.clone(),
            response.reasoning_ms,
        )
        .await;
        llm_messages.push(ChatMessage::text(
            "system",
            render_pressure_nudge(
                crate::prompts::CONTEXT_EXHAUSTED,
                &PressureNudgeNumbers {
                    estimated_tokens: scope_tokens,
                    remaining_tokens: ctx
                        .start_telemetry
                        .context_budget_tokens
                        .saturating_sub(scope_tokens),
                    budget_tokens: ctx.start_telemetry.context_budget_tokens,
                    window_tokens: ctx.start_telemetry.context_window_tokens,
                    // The exhausted rung carries no clock placeholder in its
                    // template; the elapsed value is supplied honestly from
                    // the run clock so the struct stays fully initialized.
                    elapsed_seconds: ctx
                        .holds
                        .run_started
                        .map(|started| started.elapsed().as_secs())
                        .unwrap_or(0),
                },
            ),
        ));
        self.push_oxloop_event(
            ctx.request.session_id,
            OxLoopEvent::new(
                "oxloop.context.exhausted",
                Some(ctx.iteration),
                "Context exhausted — final answer demanded",
            ),
        )
        .await;
        Ok(true)
    }

    /// Post-approval execution nudge (G3): the approval already fired this
    /// run and the model answered with prose and no tool work — the "may I
    /// begin?" shape that re-requests an approval that already happened.
    /// Held once; the nudge names the fired approval and demands execution.
    /// Never fires once any tool call has happened post-approval (disarm
    /// site at the tool branch) — a worked-then-stopped final is a
    /// completion the other hold families judge. Sits after the
    /// exhausted-context fallback (a hard resource bound wins) and before
    /// the completion gate (this nudge's cause is more specific than open
    /// todos).
    async fn hold_post_approval_prose(
        &self,
        ctx: &mut FinalAnswerContext<'_>,
        response: &mut ModelTurn,
        llm_messages: &mut Vec<ChatMessage>,
    ) -> Result<bool> {
        ctx.holds.post_approval_nudge_fired = true;
        let prose = std::mem::take(&mut response.content);
        self.append_held_assistant_turn(
            ctx.request.session_id,
            llm_messages,
            prose,
            response.reasoning_content.clone(),
            response.reasoning_ms,
        )
        .await;
        llm_messages.push(ChatMessage::text(
            "system",
            crate::prompts::PLAN_EXECUTION_NUDGE.to_string(),
        ));
        self.push_oxloop_event(
            ctx.request.session_id,
            OxLoopEvent::new(
                "oxloop.plan_mode.execution_nudge",
                Some(ctx.iteration),
                "Holding completion: the plan is already approved — begin executing it",
            ),
        )
        .await;
        Ok(true)
    }

    /// Completion gate on todos (doc on
    /// `HoldState::completion_gate_nudges`). Only when the agent has been
    /// using the `todo` tool this run (`tool_action_started` is true once
    /// any tool call ran, and `todo` is in the allowlist) — a run that
    /// never adopted a todo list is not gated by it. Declines when the list
    /// has no open items.
    /// Shadow: ask the bound `shadow_gates` provider and record the
    /// answer beside the gate's own decision. Never acts; provider failures
    /// warn and record nothing — the gate's outcome is untouched either way.
    /// Sequential on purpose: gate hits are rare and every backend caps its
    /// own call (hosted and sidecar at 30s).
    async fn emit_gate_shadow(&self, ctx: &FinalAnswerContext<'_>, state: &str, gate_action: &str) {
        let Some(provider) = &self.shadow_decision else {
            return;
        };
        // State budgets are character counts — never a mid-codepoint slice.
        let bounded: String = state.chars().take(16_000).collect();
        let questions = vec![shared::decisions::Question::Noul {
            prompt: GATE_SHADOW_NOUL.to_string(),
        }];
        let answers = match provider.ask(&bounded, &questions).await {
            Ok(answers) => answers,
            Err(error) => {
                tracing::warn!(
                    %error,
                    "completion-gate shadow decision failed; recording nothing"
                );
                return;
            }
        };
        let Some(probability) = answers.first().and_then(|answer| match &answer.value {
            shared::decisions::AnswerValue::Bool { probability } => Some(*probability),
            _ => None,
        }) else {
            tracing::warn!("completion-gate shadow returned a non-noul answer; recording nothing");
            return;
        };
        let descriptor = provider.descriptor();
        self.push_oxloop_event(
            ctx.request.session_id,
            gate_shadow_event(
                ctx.iteration,
                probability,
                gate_action,
                &descriptor.kind,
                &descriptor.version,
            ),
        )
        .await;
    }

    async fn hold_on_open_todos(
        &self,
        ctx: &mut FinalAnswerContext<'_>,
        response: &mut ModelTurn,
        llm_messages: &mut Vec<ChatMessage>,
    ) -> Result<bool> {
        let open_todos: Vec<String> = self
            .memory
            .get_session_metadata(ctx.request.session_id)
            .await
            .map(|meta| {
                shared::types::session_todos(&meta)
                    .into_iter()
                    .filter(|t| t.status != "done")
                    .map(|t| t.title)
                    .collect()
            })
            .unwrap_or_default();
        // The shadow scores THIS completion beside the gate on BOTH
        // outcomes — recorded (oxloop.decision.shadow), never acted on, and
        // before the hold path takes the prose for the held turn. The HOLD
        // verdict is emitted at the END of the hold path: an event ahead of
        // `apply_recovery_route` would record a hold the run never made if
        // the route application failed.
        if open_todos.is_empty() {
            self.emit_gate_shadow(ctx, &response.content, "pass").await;
            return Ok(false);
        }
        ctx.holds.completion_gate_nudges += 1;
        let count = open_todos.len();
        let titles = open_todos.join("`, `");
        // The model produced this prose as its "final" answer; put it in
        // front of itself (so it sees what it just said) then the
        // corrective nudge, and continue the loop rather than completing.
        // Bounded by the nudge cap above and the iteration budget, so this
        // can't run away.
        let prose = std::mem::take(&mut response.content);
        let prose_for_shadow = prose.clone();
        self.append_held_assistant_turn(
            ctx.request.session_id,
            llm_messages,
            prose,
            response.reasoning_content.clone(),
            response.reasoning_ms,
        )
        .await;
        let count_text = count.to_string();
        self.apply_recovery_route(
            ctx.request,
            llm_messages,
            shared::recovery::RecoveryEvent::CompletionGate,
            ctx.holds.completion_gate_nudges,
            &[("{count}", &count_text), ("{titles}", &titles)],
            Some(format!("Open todo items: {titles}")),
            Some(ctx.iteration),
        )
        .await?;
        self.push_oxloop_event(
            ctx.request.session_id,
            OxLoopEvent::new(
                "oxloop.completion_gate.nudge",
                Some(ctx.iteration),
                "Holding completion: todo list has open items",
            ),
        )
        .await;
        self.emit_gate_shadow(ctx, &prose_for_shadow, "hold").await;
        Ok(true)
    }

    /// Verification nudge: the run edited source files, the
    /// workspace has test suites, and no executed command ran any of them.
    /// An agent's own new check scripts share its assumptions and its blind
    /// spots; the repo's existing suites import the real module graph and
    /// encode pre-change behavior — they are what catches "my new harness
    /// passes but the game no longer boots". Held once like the completion
    /// gate: the prose goes back in front of the model, the nudge names the
    /// suites as runnable commands, and the loop continues. `verification_nudge`
    /// (default on) is the operator opt-out. Declines when every suite was
    /// already exercised, and when this exact source — hashed — was already
    /// verified earlier in the session, so a follow-up send that changed
    /// nothing is not held to re-run a green suite.
    async fn hold_for_unverified_suites(
        &self,
        ctx: &mut FinalAnswerContext<'_>,
        response: &mut ModelTurn,
        llm_messages: &mut Vec<ChatMessage>,
    ) -> Result<bool> {
        let workspace = self.session_workspace(ctx.request.session_id).await;
        let evidence = verification_evidence(&workspace, ctx.files_touched, ctx.exec_commands);
        if !evidence.source_edited || evidence.known_suites.is_empty() || evidence.testish_executed
        {
            return Ok(false);
        }
        let prior = self.session_suite_evidence(ctx.request.session_id).await;
        if suites_already_verified(&workspace, &prior, &evidence.source_paths) {
            self.push_oxloop_event(
                ctx.request.session_id,
                OxLoopEvent::new(
                    "oxloop.verification.skipped_covered",
                    Some(ctx.iteration),
                    format!(
                        "Suite already ran in this session over unchanged source ({} file(s))",
                        evidence.source_paths.len()
                    ),
                ),
            )
            .await;
            return Ok(false);
        }
        ctx.holds.verification_nudge_fired = true;
        let mut known_suites = evidence.known_suites;
        known_suites.truncate(3);
        let suites = known_suites.join("`, `");
        let prose = std::mem::take(&mut response.content);
        self.append_held_assistant_turn(
            ctx.request.session_id,
            llm_messages,
            prose,
            response.reasoning_content.clone(),
            response.reasoning_ms,
        )
        .await;
        llm_messages.push(ChatMessage::text(
            "system",
            crate::prompts::VERIFICATION_NUDGE.replace("{suites}", &suites),
        ));
        self.push_oxloop_event(
            ctx.request.session_id,
            OxLoopEvent::new(
                "oxloop.verification.nudge",
                Some(ctx.iteration),
                format!(
                    "Holding completion: source changed but no executed \
                     command ran tests (suites: {suites})"
                ),
            ),
        )
        .await;
        Ok(true)
    }

    /// Narration nudge: a zero-work run (no tool
    /// calls, no changes) whose final prose reads as a mid-thought "here's
    /// what I'm about to do" narration is held once and asked for an actual
    /// report — acted results or a plain statement that the task is
    /// finished or blocked. Held once per run; after it the next final
    /// answer is honored. `narration_nudge` (default on) is the operator
    /// opt-out.
    async fn hold_unfinished_narration(
        &self,
        ctx: &mut FinalAnswerContext<'_>,
        response: &mut ModelTurn,
        llm_messages: &mut Vec<ChatMessage>,
    ) -> Result<bool> {
        ctx.holds.narration_nudge_fired = true;
        let prose = std::mem::take(&mut response.content);
        self.append_held_assistant_turn(
            ctx.request.session_id,
            llm_messages,
            prose,
            response.reasoning_content.clone(),
            response.reasoning_ms,
        )
        .await;
        llm_messages.push(ChatMessage::text(
            "system",
            crate::prompts::NARRATION_NUDGE.to_string(),
        ));
        self.push_oxloop_event(
            ctx.request.session_id,
            OxLoopEvent::new(
                "oxloop.narration.nudge",
                Some(ctx.iteration),
                "Holding completion: zero-work run ended on narration \
                 of intent instead of a report",
            ),
        )
        .await;
        Ok(true)
    }
}

/// A content-only model turn, shared by the two fixture modules below.
#[cfg(test)]
fn sample_turn(content: &str) -> crate::turn_source::ModelTurn {
    crate::turn_source::ModelTurn {
        content: content.to_string(),
        reasoning_content: None,
        tool_calls: Vec::new(),
        finish_reason: None,
        usage: llm_providers::TokenUsage::default(),
        reasoning_ms: None,
        stream_timing: crate::turn_source::TurnStreamTiming::default(),
        text_truncated: false,
        stream_cap_bytes: None,
    }
}

/// Owned scaffolding for the gate fixtures below: the config, request,
/// emitter, budget and telemetry the final-answer gates read. One rig for both
/// fixture modules — `FinalAnswerContext` carries a dozen-odd fields, and two
/// hand-maintained copies of this literal would drift into testing different
/// shapes. `ctx` borrows the rig plus caller-owned mutable gate state.
#[cfg(test)]
struct GateRig {
    posture: config::Posture,
    config: config::Config,
    request: PromptRunRequest<'static>,
    emitter: crate::activity::ActivityEmitter,
    budget: IterationBudget,
    telemetry: OxLoopTelemetry,
    files_touched: std::collections::BTreeSet<String>,
}

#[cfg(test)]
impl GateRig {
    fn new(session_id: &str) -> Self {
        let config = config::Config::default();
        Self {
            posture: config::Posture::Handholding,
            telemetry: OxLoopTelemetry::from_usage(
                &config,
                &ContextUsageReport::default(),
                config.agent.loop_config.compression_threshold,
            ),
            config,
            request: PromptRunRequest {
                session_id: Box::leak(Box::new(session_id.to_string())),
                user_message: "task",
                channel: "chat",
                user_id: None,
                route_context: None,
                bindings: None,
            },
            emitter: crate::activity::ActivityEmitter::none(),
            budget: IterationBudget::new(4),
            files_touched: std::collections::BTreeSet::new(),
        }
    }

    fn at(&mut self, posture: config::Posture) -> &mut Self {
        self.posture = posture;
        self
    }

    fn ctx<'a>(
        &'a mut self,
        holds: &'a mut HoldState,
        plan_mode: &'a mut bool,
        allowed_tool_names: &'a HashSet<String>,
        workspace_action_expected: bool,
    ) -> FinalAnswerContext<'a> {
        FinalAnswerContext {
            request: &self.request,
            emitter: &self.emitter,
            holds,
            plan_mode,
            budget: &mut self.budget,
            allowed_tool_names,
            files_touched: &self.files_touched,
            exec_commands: &[],
            workspace_action_expected,
            start_telemetry: &self.telemetry,
            tool_surface_tokens: 0,
            iteration: 0,
            run_id: "run-test",
            loop_config: &self.config.agent.loop_config,
            enter_plan_mode_on_wire: true,
            posture: self.posture,
        }
    }
}

#[cfg(test)]
mod final_gate_tests {

    #[test]
    fn gate_shadow_event_carries_the_audit_payload_contract() {
        // `decisions audit` reads exactly these keys (probability against
        // gate_action at 0.5, plus the provider identity for the descriptor
        // report) — this test is the lockstep with crates/cli/decisions.rs.
        let event = super::gate_shadow_event(7, 0.87, "hold", "sidecar", "fixture-1.0");
        assert_eq!(event.name, "oxloop.decision.shadow");
        assert_eq!(event.iteration, Some(7));
        assert!(event.message.contains("p=0.87"), "{}", event.message);
        assert!(event.message.contains("hold"), "{}", event.message);
        let payload = event.payload.expect("payload present");
        assert_eq!(
            payload.get("slot").and_then(|v| v.as_str()),
            Some("shadow_gates")
        );
        assert_eq!(
            payload.get("gate").and_then(|v| v.as_str()),
            Some("completion_gate")
        );
        assert_eq!(
            payload.get("gate_action").and_then(|v| v.as_str()),
            Some("hold")
        );
        assert_eq!(
            payload.get("probability").and_then(|v| v.as_f64()),
            Some(0.87)
        );
        assert_eq!(
            payload.pointer("/provider/kind").and_then(|v| v.as_str()),
            Some("sidecar")
        );
        assert_eq!(
            payload
                .pointer("/provider/version")
                .and_then(|v| v.as_str()),
            Some("fixture-1.0")
        );
        let pass = super::gate_shadow_event(2, 0.31, "pass", "jev", "jev-1.13.0");
        assert_eq!(
            pass.payload
                .as_ref()
                .and_then(|p| p.get("gate_action"))
                .and_then(|v| v.as_str()),
            Some("pass")
        );
    }

    use super::*;
    use crate::runner::holds::HOLD_GATES;

    #[tokio::test]
    async fn spent_background_budget_reports_once_and_still_accepts_a_late_result() {
        use crate::runner::tests::{pause_gate_agent, planner_stream};
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (agent, session, mut bindings, _, _) = pause_gate_agent(&calls).await;
        let mut rig = GateRig::new(&session);
        bindings.swarm = Some(planner_stream(0, true));
        rig.request.bindings = Some(bindings.clone());
        let mut holds = HoldState {
            background_wait_spent: BACKGROUND_WAIT_BUDGET,
            ..HoldState::default()
        };
        let mut plan_mode = false;
        let tools = HashSet::new();
        let mut messages = Vec::new();
        for expected in [true, false] {
            let mut ctx = rig.ctx(&mut holds, &mut plan_mode, &tools, false);
            let held = tokio::time::timeout(
                std::time::Duration::from_secs(1),
                agent.drain_background_children(&mut ctx, &mut messages),
            )
            .await
            .expect("spent budget must not park")
            .unwrap();
            assert_eq!(held, expected);
        }
        assert_eq!(messages.len(), 1);
        bindings.swarm = Some(planner_stream(1, false));
        rig.request.bindings = Some(bindings);
        let mut ctx = rig.ctx(&mut holds, &mut plan_mode, &tools, false);
        assert!(agent
            .drain_background_children(&mut ctx, &mut messages)
            .await
            .unwrap());
        assert_eq!(messages.len(), 2);
    }

    #[test]
    fn every_final_gate_is_registered_with_a_tier() {
        for gate in FINAL_ANSWER_GATES {
            let id = gate.id();
            let registered = HOLD_GATES.iter().any(|spec| spec.id == id);
            assert!(
                registered,
                "final gate `{id}` has no HOLD_GATES row — the posture dial \
                 could not resolve its tier"
            );
        }
    }

    #[test]
    fn final_gate_order_pins_the_load_bearing_pairs() {
        let position = |id: &str| {
            FINAL_ANSWER_GATES
                .iter()
                .position(|gate| gate.id() == id)
                .unwrap_or_else(|| panic!("gate {id} missing from the pipeline"))
        };
        // A hard resource bound wins over the todo nudge: pushing the
        // completion prompt into an exhausted context worsens the overflow.
        assert!(position("exhausted_context_fallback") < position("completion_gate"));
        // The prose-only contract hold precedes the plan-approval machinery.
        assert!(position("tool_required_hold") < position("plan_approval_gate"));
        // The post-approval nudge's cause is more specific than open todos.
        assert!(position("post_approval_hold") < position("completion_gate"));
        // Narration is the last, weakest heuristic.
        assert!(position("completion_gate") < position("verification_nudge"));
        assert!(position("verification_nudge") < position("narration_nudge"));
    }

    #[test]
    fn completion_and_narration_split_on_tool_work() {
        // The completion gate requires tool work this run; the narration
        // nudge requires its absence. They can never both fire on the same
        // answer — assert both polarities through the real arming
        // predicates against the same context shape.
        let mut rig = GateRig::new("sess-final-gates");
        let mut plan_mode = false;
        let tools: HashSet<String> = ["todo".to_string()].into_iter().collect();
        let mut worked_holds = HoldState {
            tool_action_started: true,
            ..HoldState::default()
        };
        let worked_ctx = rig.ctx(&mut worked_holds, &mut plan_mode, &tools, false);
        let narrating = sample_turn("I'll start with the failing test");
        assert!(FinalGate::CompletionGate.armed(&worked_ctx, &narrating));
        assert!(!FinalGate::Narration.armed(&worked_ctx, &narrating));

        let mut untouched_holds = HoldState::default();
        let untouched_ctx = rig.ctx(&mut untouched_holds, &mut plan_mode, &tools, false);
        assert!(!FinalGate::CompletionGate.armed(&untouched_ctx, &narrating));
        assert!(FinalGate::Narration.armed(&untouched_ctx, &narrating));
    }

    #[test]
    fn tool_required_needs_the_workspace_contract_and_plan_mode_owns_plan_mode() {
        let mut rig = GateRig::new("sess-final-gates");
        let tools: HashSet<String> = HashSet::new();
        let prose = sample_turn("Done!");

        let mut plan_mode = false;
        let mut holds = HoldState::default();
        let ctx = rig.ctx(&mut holds, &mut plan_mode, &tools, false);
        // Not armed without a workspace-action classification, and the
        // exhausted fallback IS armed by the built-in defaults (its fire
        // method still has to price the context before holding).
        assert!(!FinalGate::ToolRequired.armed(&ctx, &prose));
        assert!(!FinalGate::PlanApproval.armed(&ctx, &prose));
        assert!(FinalGate::ExhaustedContext.armed(&ctx, &prose));

        let mut planned_mode = true;
        let mut planned_holds = HoldState::default();
        let planned_ctx = rig.ctx(&mut planned_holds, &mut planned_mode, &tools, false);
        // Under plan mode the plan-approval gate owns the no-tool-call
        // answer and the exhausted fallback disarms.
        assert!(FinalGate::PlanApproval.armed(&planned_ctx, &prose));
        assert!(!FinalGate::ExhaustedContext.armed(&planned_ctx, &prose));
    }
}

#[cfg(test)]
mod tier_filter_tests {
    use super::*;

    fn worked_holds() -> HoldState {
        HoldState {
            tool_action_started: true,
            ..HoldState::default()
        }
    }

    fn todo_tools() -> HashSet<String> {
        ["todo".to_string()].into_iter().collect()
    }

    /// The A3 row contract for the walker gates, parametrized across the
    /// three postures: completion (balanced), narration (handholding),
    /// verification (balanced), post-approval (handholding), exhausted
    /// context (balanced).
    #[test]
    fn final_gates_follow_the_posture_tier_map() {
        let turn = sample_turn("I'll start with the failing test");

        for posture in [config::Posture::Handholding, config::Posture::Balanced] {
            let mut rig = GateRig::new("sess-tier");
            rig.posture = posture;
            let mut plan_mode = false;
            let tools = todo_tools();
            let mut worked = worked_holds();
            let worked_ctx = rig.ctx(&mut worked, &mut plan_mode, &tools, false);
            assert!(
                FinalGate::CompletionGate.armed(&worked_ctx, &turn),
                "completion stays armed at {posture:?}"
            );
            assert!(
                FinalGate::ExhaustedContext.armed(&worked_ctx, &turn),
                "exhausted context stays armed at {posture:?}"
            );

            // Narration requires a zero-work run and sits at the
            // handholding-only tier: balanced already distrusts the
            // shape heuristic (A3 row 14).
            let mut rig = GateRig::new("sess-tier");
            rig.posture = posture;
            let mut plan_mode = false;
            let tools = todo_tools();
            let mut untouched = HoldState::default();
            let untouched_ctx = rig.ctx(&mut untouched, &mut plan_mode, &tools, false);
            let expected = matches!(posture, config::Posture::Handholding);
            assert_eq!(
                FinalGate::Narration.armed(&untouched_ctx, &turn),
                expected,
                "narration follows its handholding-only tier at {posture:?}"
            );
        }

        // Trusted: every hold-class gate is off; approval machinery and
        // the background drain (Trusted-tier rows) stay armed.
        let mut rig = GateRig::new("sess-tier");
        rig.at(config::Posture::Trusted);
        let mut plan_mode = false;
        let tools = todo_tools();
        let mut worked = worked_holds();
        let worked_ctx = rig.ctx(&mut worked, &mut plan_mode, &tools, false);
        assert!(!FinalGate::CompletionGate.armed(&worked_ctx, &turn));
        assert!(!FinalGate::ExhaustedContext.armed(&worked_ctx, &turn));

        let mut rig = GateRig::new("sess-tier");
        rig.at(config::Posture::Trusted);
        let mut plan_mode = false;
        let tools = todo_tools();
        let mut untouched = HoldState::default();
        let untouched_ctx = rig.ctx(&mut untouched, &mut plan_mode, &tools, false);
        assert!(!FinalGate::Narration.armed(&untouched_ctx, &turn));
        assert!(!FinalGate::Verification.armed(&untouched_ctx, &turn));

        // Approval machinery is a Trusted-tier row: armed at every
        // posture even when the armed-state flags are set.
        let mut rig = GateRig::new("sess-tier");
        rig.at(config::Posture::Trusted);
        let mut plan_mode = true;
        let tools = todo_tools();
        let mut armed_holds = HoldState {
            post_approval_nudge_armed: true,
            ..HoldState::default()
        };
        let ctx = rig.ctx(&mut armed_holds, &mut plan_mode, &tools, false);
        assert!(
            FinalGate::PlanApproval.armed(&ctx, &turn),
            "the plan-approval gate is approval machinery, not a nudge"
        );
    }

    /// A2 in both directions: an explicit `false` pins a gate off even
    /// where its tier arms it; an explicit `true` pins it on even at a
    /// tier that would drop it.
    #[test]
    fn explicit_pins_beat_the_posture_tier() {
        let turn = sample_turn("I'll implement the migration");

        // Pin-off: completion pinned false at handholding (its tier arms
        // it) — the pin wins.
        let mut rig = GateRig::new("sess-tier");
        rig.config.agent.loop_config.completion_gate = Some(false);
        let mut plan_mode = false;
        let tools = todo_tools();
        let mut holds = worked_holds();
        let ctx = rig.ctx(&mut holds, &mut plan_mode, &tools, false);
        assert!(!FinalGate::CompletionGate.armed(&ctx, &turn));

        // Pin-on: narration is a handholding-only tier; pinning it true
        // arms it at trusted too.
        let mut rig = GateRig::new("sess-tier");
        rig.at(config::Posture::Trusted);
        rig.config.agent.loop_config.narration_nudge = true; // built-in default layer -> posture decides -> off
        let mut plan_mode = false;
        let tools = todo_tools();
        let mut holds = HoldState::default();
        let ctx = rig.ctx(&mut holds, &mut plan_mode, &tools, false);
        assert!(
            !FinalGate::Narration.armed(&ctx, &turn),
            "a bool flag at its true default defers to the posture"
        );

        // Pin-on via the post-approval six-pin at trusted.
        let mut rig = GateRig::new("sess-tier");
        rig.at(config::Posture::Trusted);
        rig.config.agent.loop_config.post_approval_hold = Some(true);
        let mut plan_mode = false;
        let tools = todo_tools();
        let mut holds = HoldState {
            post_approval_nudge_armed: true,
            ..HoldState::default()
        };
        let ctx = rig.ctx(&mut holds, &mut plan_mode, &tools, false);
        assert!(FinalGate::PostApproval.armed(&ctx, &turn));
    }

    /// The tool-required tighten: handholding pokes on the policy alone;
    /// balanced holds only a confident work-shape reply (action verb, no
    /// `?`); trusted honors prose-only answers outright.
    #[test]
    fn tool_required_tightens_at_balanced() {
        let question = "What should I do about the flaky test?";
        let action = "I'll fix the flaky test first.";

        let mut rig = GateRig::new("sess-tier");
        rig.posture = config::Posture::Handholding;
        let mut plan_mode = false;
        let tools = HashSet::new();
        let mut holds = HoldState::default();
        let ctx = rig.ctx(&mut holds, &mut plan_mode, &tools, true);
        assert!(
            FinalGate::ToolRequired.armed(&ctx, &sample_turn(question)),
            "handholding pokes on the workspace policy alone"
        );

        let mut rig = GateRig::new("sess-tier");
        rig.posture = config::Posture::Balanced;
        let mut plan_mode = false;
        let tools = HashSet::new();
        let mut holds = HoldState::default();
        let ctx = rig.ctx(&mut holds, &mut plan_mode, &tools, true);
        assert!(
            !FinalGate::ToolRequired.armed(&ctx, &sample_turn(question)),
            "balanced honors a question — it is an ask, not a refusal"
        );
        assert!(
            FinalGate::ToolRequired.armed(&ctx, &sample_turn(action)),
            "balanced pokes confident work shape"
        );

        let mut rig = GateRig::new("sess-tier");
        rig.posture = config::Posture::Trusted;
        let mut plan_mode = false;
        let tools = HashSet::new();
        let mut holds = HoldState::default();
        let ctx = rig.ctx(&mut holds, &mut plan_mode, &tools, true);
        assert!(
            !FinalGate::ToolRequired.armed(&ctx, &sample_turn(action)),
            "trusted honors prose-only answers outright"
        );
    }
}
