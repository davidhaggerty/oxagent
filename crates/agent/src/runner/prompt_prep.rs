//! Prompt preparation and plan/consult gating helpers: the
//! text/multimodal prompt builders feeding run_prepared_prompt,
//! and the consult/plan-mode tool presence checks with their
//! preamble.

use super::*;

/// The persisted-message depth at which the task anchor starts riding the
/// Post-history tail: drift was reproduced at 260 messages and
/// never in short threads; 40 matches the desktop's "long thread" territory
/// while staying well under the observed drift zone.
const TASK_ANCHOR_HISTORY_MESSAGES: usize = 40;

impl Agent {
    pub(crate) async fn prepare_text_prompt(
        &self,
        request: PromptBuildRequest<'_>,
    ) -> Result<PreparedPrompt> {
        let user_message = ChatMessage::text("user", request.prompt_message);
        self.prepare_prompt(request, user_message).await
    }

    pub(crate) async fn prepare_multimodal_prompt(
        &self,
        request: PromptBuildRequest<'_>,
        media: &TurnMedia,
    ) -> Result<PreparedPrompt> {
        let mut parts: Vec<ContentPart> = vec![ContentPart::Text {
            text: request.prompt_message.to_string(),
        }];
        for image in &media.images {
            parts.push(ContentPart::ImageUrl {
                image_url: ImageUrl {
                    url: image.url.clone(),
                    detail: image.detail.clone(),
                },
            });
        }
        // Audio rides after the images on the same user turn. It never makes
        // the turn vision-only — `inline_images_attached` stays image-only, so
        // an audio attachment keeps the full tool surface.
        for audio in &media.audio {
            parts.push(ContentPart::InputAudio {
                input_audio: InputAudio {
                    data: audio.data.clone(),
                    format: audio.format.clone(),
                },
            });
        }

        self.prepare_prompt(request, ChatMessage::multimodal("user", parts))
            .await
    }

    pub(crate) async fn prepare_prompt(
        &self,
        request: PromptBuildRequest<'_>,
        user_message: ChatMessage,
    ) -> Result<PreparedPrompt> {
        // Resolve the per-session generation-setting overrides once, here at
        // the async boundary (the sync helpers below — build_system_prompt,
        // compile_history — can't read session metadata themselves). These are
        // the effective values: override if set, else the agent config default.
        // Resolved BEFORE build_context so the auto-compaction dispatch inside
        // it can replay the same override-derived sections in its cache-warm
        // summarizer prefix (see `compose_warm_prefix`).
        let mut overrides = self.session_overrides(request.session_id).await;
        // Goal-run autonomy is run-scoped (derived from the channel), not
        // session metadata — set it here so the system prompt, the tool index,
        // and the wire surface all resolve consistently off one struct.
        overrides.goal_autonomous = request.goal_run;
        // Same one-struct rule for the pure-vision turn: the entrypoint flips
        // it before any builder runs, so the system prompt's tool index and
        // the wire surface below never disagree about what this turn can call.
        overrides.image_turn_vision_only =
            self.image_turn_is_vision_only(request.inline_images_attached);
        // Run-start domain-admission resolution: persisted admissions ∪ the
        // keyword classification of this send, persisted so every downstream
        // consumer (wire surface, tool index, dispatch, mid-run rebuilds)
        // reads one stable set — nothing classifies again mid-run.
        let domain_admissions = self
            .resolve_domain_admissions(request.session_id, request.routing_text, &mut overrides)
            .await;
        let context = self
            .build_context_with_inputs(
                request.session_id,
                request.routing_text,
                &overrides,
                request.inline_images_attached,
                request.frozen_stable_workspace_brief.as_deref(),
            )
            .await?;
        // Captured before the brief is consumed below: the run-start stable
        // brief, replayed verbatim by this run's mid-run prompt rebuilds.
        let stable_workspace_brief = context.workspace_brief.clone();
        let injected_instruction_paths = context.instruction_paths.clone();

        // System-prompt assembly. When the agent has a non-empty custom system
        // prompt, it fully *replaces* the built-in OxAgent preamble (the user
        // asked for overrideable prompts) — but the dynamic tool list is still
        // appended so small local models that lean on textual tool descriptions
        // keep working. With no custom prompt, the built-in base runs unchanged.
        let mut llm_messages = Vec::new();
        let mut system_prompt_usage = ContextSectionUsage::default();
        let mut custom_system_prompt_usage = ContextSectionUsage::default();
        let (system_text, used_custom) = self.system_prompt_text(&overrides);
        {
            let message = ChatMessage::text("system", system_text);
            let usage = usage_for_messages(std::slice::from_ref(&message));
            llm_messages.push(message);
            if used_custom {
                custom_system_prompt_usage = usage;
            } else {
                system_prompt_usage = usage;
            }
        }

        // Guardrails: always-on, fixed slot ahead of the conditional autonomy
        // line (see `crate::prompts::GUARDRAILS` for why it is not persona or
        // base text). Accounted under the system-prompt slice.
        let guardrails = ChatMessage::text("system", crate::prompts::GUARDRAILS);
        let guardrails_usage = usage_for_messages(std::slice::from_ref(&guardrails));
        system_prompt_usage.serialized_chars += guardrails_usage.serialized_chars;
        system_prompt_usage.estimated_tokens += guardrails_usage.estimated_tokens;
        system_prompt_usage.message_count += guardrails_usage.message_count;
        llm_messages.push(guardrails);

        // Dynamic autonomy preamble: tell the model its resolved approval
        // policy and sandbox mode for this session up front, so it can plan
        // around its autonomy level instead of discovering it reactively from
        // tool errors. Reads the per-session overrides (PR 3) and falls back to
        // the configured values. Omitted only when both resolve to the defaults
        // AND no override is set — otherwise the line is always present so the
        // model always knows where it stands.
        if let Some(autonomy_line) = self.build_autonomy_preamble(request.session_id).await {
            llm_messages.push(ChatMessage::text("system", autonomy_line));
        }

        let tool_schemas = self.build_tool_schemas(
            request.inline_images_attached,
            overrides.swarm_tools,
            overrides.grug_surface,
            &domain_admissions,
            overrides.goal_autonomous,
            overrides.git_workspace,
        );
        // A turn is a workspace turn when the stable brief OR the volatile
        // state tail is non-empty — the tail keeps carrying the signal for
        // skill-triggered messages on otherwise empty workspaces.
        let has_workspace_context =
            !context.workspace_brief.is_empty() || !context.workspace_state.is_empty();
        let workspace_action_expected = self
            .workspace_action_expected(
                request.session_id,
                request.routing_text,
                request.inline_images_attached,
                has_workspace_context,
                &tool_schemas,
            )
            .await;

        let mut session_brief_usage = if context.session_brief.is_empty() {
            ContextSectionUsage::default()
        } else {
            let message = ChatMessage::text("system", context.session_brief.clone());
            let usage = usage_for_messages(std::slice::from_ref(&message));
            llm_messages.push(message);
            usage
        };

        let workspace_brief_usage = if context.workspace_brief.is_empty() {
            ContextSectionUsage::default()
        } else {
            let message = ChatMessage::text("system", context.workspace_brief.clone());
            let usage = usage_for_messages(std::slice::from_ref(&message));
            llm_messages.push(message);
            usage
        };
        let mut workspace_state_usage = ContextSectionUsage::default();
        // The post-history system tail (volatile session state, workspace
        // state, the task anchor) as one measured block. It displays inside
        // `session_brief`/`workspace_state`, but it sits INSIDE the trailing
        // message run rather than ahead of the history, so a live re-price has
        // to subtract it to find the conversation slice.
        let mut tails_usage = ContextSectionUsage::default();

        let tool_policy_usage = if workspace_action_expected {
            let message = ChatMessage::text("system", crate::prompts::TOOL_USE_CONTRACT);
            let usage = usage_for_messages(std::slice::from_ref(&message));
            llm_messages.push(message);
            usage
        } else {
            ContextSectionUsage::default()
        };

        let history_summary_usage = if context.summary.is_empty() {
            ContextSectionUsage::default()
        } else {
            // When the context was served from a compaction checkpoint, append
            // a window-identity note: the
            // model is in a summarized window and must not expect verbatim
            // recall of earlier messages. Folded into the summary message so
            // the context breakdown counts it under the summary slice.
            let summary_text = match &context.checkpoint_id {
                Some(checkpoint_id) => format!(
                    "{}\n\n{}",
                    context.summary,
                    crate::prompts::compacted_window_note(checkpoint_id)
                ),
                None => context.summary.clone(),
            };
            let message = history_summary_message(&summary_text);
            let usage = usage_for_messages(std::slice::from_ref(&message));
            llm_messages.push(message);
            usage
        };

        let total_history_messages = {
            let memory = self.memory.as_ref();
            memory.get_history(request.session_id).await.len()
        };
        // The session workspace anchors the tool-output spool (`/…/.oxagent/
        // spool/<session>/`), where the full text of truncated tool results is
        // written for the model to `read` back.
        let workspace = self.session_workspace(request.session_id).await;
        let history_usage =
            self.compile_history(request.session_id, &workspace, &context.history, &overrides);
        llm_messages.extend(history_usage.llm_messages.clone());

        // The tail a compaction preserves verbatim — the post-compaction
        // floor's history component. Measured on the COMPILED messages so the
        // estimate shares the wire view's per-row tool-output caps; last
        // `protect_last_n` messages, mirroring the windowing the manual and
        // auto compaction paths retain.
        let retained_window_usage = {
            let keep = self.config.agent.loop_config.protect_last_n.max(1);
            let start = history_usage.llm_messages.len().saturating_sub(keep);
            usage_for_messages(&history_usage.llm_messages[start..])
        };

        // Volatile workspace state (git line, repo map, triggered skills) goes
        // AFTER history, just before the current user message — the dynamic-last
        // ordering that keeps the cached history prefix alive across turns. A
        // workspace edit changes this tail, not the stable brief above history.
        // Reported as its own `workspace_state` slice rather than folded into
        // the brief: the tail's contributors (`[agent.loop] repo_map`,
        // `project_memory`) are independently switchable from the brief's
        // instruction tiers, so the operator needs them to read as separate
        // line items rather than one "Briefs" number.
        //
        // The volatile session state (todos, work-state goal, alerts) joins the
        // same post-history region for the same reason: these mutate mid-run —
        // a todo update between iterations would rewrite the session brief
        // AHEAD of history and re-bill the entire cached prefix at the miss
        // rate. Accounted under the `session_brief` slice.
        if !context.session_state.is_empty() {
            let message = ChatMessage::text("system", context.session_state.clone());
            let usage = usage_for_messages(std::slice::from_ref(&message));
            session_brief_usage.serialized_chars += usage.serialized_chars;
            session_brief_usage.estimated_tokens += usage.estimated_tokens;
            session_brief_usage.message_count += usage.message_count;
            tails_usage.serialized_chars += usage.serialized_chars;
            tails_usage.estimated_tokens += usage.estimated_tokens;
            tails_usage.message_count += usage.message_count;
            llm_messages.push(message);
        }
        if !context.workspace_state.is_empty() {
            let message = ChatMessage::text("system", context.workspace_state.clone());
            let usage = usage_for_messages(std::slice::from_ref(&message));
            workspace_state_usage.serialized_chars += usage.serialized_chars;
            workspace_state_usage.estimated_tokens += usage.estimated_tokens;
            workspace_state_usage.message_count += usage.message_count;
            tails_usage.serialized_chars += usage.serialized_chars;
            tails_usage.estimated_tokens += usage.estimated_tokens;
            tails_usage.message_count += usage.message_count;
            llm_messages.push(message);
        }

        // Task anchor: a deep transcript is the drift vector —
        // the model re-reads an earlier turn and answers THAT task
        // confidently (three consecutive wrong-task runs at 260 messages;
        // the identical prompt landed first try in an empty thread). One
        // static anchor line immediately before the current user message
        // re-points attention at the newest request, including the
        // "unanswered offer becomes an open task" pattern. Only long threads
        // pay for it — drift has never been observed in short ones — and the
        // post-history placement appends after the compiled history, so the
        // provider's cached prefix never shifts.
        if self.config.agent.loop_config.task_anchor
            && GateTier::Balanced.arms_at(overrides.loop_posture)
            && total_history_messages >= TASK_ANCHOR_HISTORY_MESSAGES
        {
            let message = ChatMessage::text("system", crate::prompts::TASK_ANCHOR);
            let usage = usage_for_messages(std::slice::from_ref(&message));
            session_brief_usage.serialized_chars += usage.serialized_chars;
            session_brief_usage.estimated_tokens += usage.estimated_tokens;
            session_brief_usage.message_count += usage.message_count;
            tails_usage.serialized_chars += usage.serialized_chars;
            tails_usage.estimated_tokens += usage.estimated_tokens;
            tails_usage.message_count += usage.message_count;
            llm_messages.push(message);
        }

        let current_user_usage = usage_for_messages(std::slice::from_ref(&user_message));
        llm_messages.push(user_message);

        // The named slices, kept for the run: a live re-price measures the
        // conversation against them, so the meter and the prompt on the wire
        // share one basis.
        let slices = PromptSlices {
            system_prompt: system_prompt_usage,
            custom_system_prompt: custom_system_prompt_usage,
            history_summary: history_summary_usage,
            session_brief: session_brief_usage,
            workspace_brief: workspace_brief_usage,
            workspace_state: workspace_state_usage,
            tool_policy: tool_policy_usage,
            current_user: current_user_usage,
            tails: tails_usage,
        };

        let usage = self
            .price_prompt(PromptPriceInputs {
                session_id: request.session_id,
                slices: slices.clone(),
                history: history_usage.usage,
                reasoning: history_usage.reasoning_usage,
                tool_messages_included: history_usage.tool_messages_included,
                tool_messages_truncated: history_usage.tool_messages_truncated,
                retained_window: retained_window_usage,
                total_history_messages,
                llm_messages: &llm_messages,
                tool_schemas: &tool_schemas,
                compression_threshold: overrides.compression_threshold,
                compact_mode: overrides.compact_mode,
                max_history_window: overrides.max_history_window,
                inline_images_attached: request.inline_images_attached,
                checkpoint_id: context.checkpoint_id.clone(),
                checkpoint_details: context.checkpoint_details.clone(),
                brief_sections: context.brief_sections.clone(),
            })
            .await;

        Ok(PreparedPrompt {
            llm_messages,
            tool_schemas,
            workspace_action_expected,
            usage,
            stable_workspace_brief,
            injected_instruction_paths,
            vision_only: overrides.image_turn_vision_only,
            compacted: context.compacted,
            slices,
        })
    }
}

impl Agent {
    /// Price an assembled prompt into a `ContextUsageReport`.
    ///
    /// The single place the report's totals, window geometry, and
    /// provider-anchored projection are computed — so a caller that already
    /// holds a wire prompt (the runner, for a live run) prices it exactly the
    /// way the run-start assembly did, and the two can never drift.
    pub(crate) async fn price_prompt(&self, inputs: PromptPriceInputs<'_>) -> ContextUsageReport {
        let tool_schemas_usage = usage_for_tools(inputs.tool_schemas);
        let total_serialized_chars = inputs.slices.system_prompt.serialized_chars
            + inputs.slices.custom_system_prompt.serialized_chars
            + inputs.slices.history_summary.serialized_chars
            + inputs.slices.session_brief.serialized_chars
            + inputs.slices.workspace_brief.serialized_chars
            + inputs.slices.workspace_state.serialized_chars
            + inputs.slices.tool_policy.serialized_chars
            + inputs.history.serialized_chars
            + inputs.slices.current_user.serialized_chars
            + tool_schemas_usage.serialized_chars;
        let total_estimated_tokens = inputs.slices.system_prompt.estimated_tokens
            + inputs.slices.custom_system_prompt.estimated_tokens
            + inputs.slices.history_summary.estimated_tokens
            + inputs.slices.session_brief.estimated_tokens
            + inputs.slices.workspace_brief.estimated_tokens
            + inputs.slices.workspace_state.estimated_tokens
            + inputs.slices.tool_policy.estimated_tokens
            + inputs.history.estimated_tokens
            + inputs.slices.current_user.estimated_tokens
            + tool_schemas_usage.estimated_tokens;

        // Context-window accounting: the resolved per-model window and the
        // compaction budget derived from it — the meter's true denominator.
        // The projected total re-bases the heuristic message surface on the
        // provider's last reported prompt tokens when an anchor exists.
        let context_window_tokens = self.config.agent.loop_config.context_window_tokens;
        let budget_tokens = shared::compaction::compression_budget_tokens(
            shared::compaction::effective_window_tokens(
                context_window_tokens,
                self.config.agent.loop_config.fallback_buffer_tokens,
            ),
            inputs.compression_threshold,
        );
        let projected_total_tokens = self
            .projected_surface_tokens(inputs.session_id, {
                // Same basis the anchor sampled: message surface PLUS the run's
                // tool-surface constant. The sample site adds the tools, so the
                // projection input must too — a messages-only input subtracts
                // the tool constant from the provider-reported total and reads
                // ~9k low with the built-in catalog.
                crate::context::estimate_message_surface(inputs.llm_messages)
                    + tool_schemas_usage.estimated_tokens
            })
            .await;

        let history_messages_included = inputs.history.message_count;
        ContextUsageReport {
            session_id: inputs.session_id.clone(),
            model: self.llm.model().to_string(),
            estimator: "dsh_token_meter_v1".to_string(),
            compact_mode: inputs.compact_mode,
            includes_images: inputs.inline_images_attached,
            max_history_window: inputs.max_history_window,
            history_messages_total: inputs.total_history_messages,
            history_messages_included,
            history_messages_summarized: inputs
                .total_history_messages
                .saturating_sub(history_messages_included),
            history_tool_messages_included: inputs.tool_messages_included,
            history_tool_messages_truncated: inputs.tool_messages_truncated,
            checkpoint_id: inputs.checkpoint_id,
            checkpoint_files_read: inputs.checkpoint_details.read_files.clone(),
            checkpoint_files_modified: inputs.checkpoint_details.modified_files.clone(),
            prompt_message_count: inputs.llm_messages.len(),
            tool_count: inputs.tool_schemas.len(),
            tool_names: inputs
                .tool_schemas
                .iter()
                .map(|tool| tool.name.clone())
                .collect(),
            system_prompt: inputs.slices.system_prompt,
            custom_system_prompt: inputs.slices.custom_system_prompt,
            history_summary: inputs.slices.history_summary,
            session_brief: inputs.slices.session_brief,
            workspace_brief: inputs.slices.workspace_brief,
            workspace_state: inputs.slices.workspace_state,
            brief_sections: inputs.brief_sections,
            recent_history: inputs.history,
            reasoning: inputs.reasoning,
            current_user: inputs.slices.current_user,
            retained_window: inputs.retained_window,
            tool_schemas: tool_schemas_usage,
            tool_policy: inputs.slices.tool_policy,
            total_serialized_chars,
            total_estimated_tokens,
            context_window_tokens,
            budget_tokens,
            projected_total_tokens,
            estimated_tokens_source: if projected_total_tokens.is_some() {
                "provider_anchored".to_string()
            } else {
                "heuristic".to_string()
            },
        }
    }

    /// Publish the prompt a live run is carrying.
    ///
    /// A run assembles its prompt once and then appends to it, so a fresh
    /// re-derivation (`inspect_context`) prices a different prompt than the one
    /// on the wire — and the usage anchor's `reported + (surface_now − sampled)`
    /// books that difference as growth (measured: 819k displayed against a
    /// 317,513-token bill). While a run is live the meter, the popover, and
    /// `GET /context` read this frame instead.
    pub(crate) async fn publish_live_prompt(
        &self,
        session_id: &SessionId,
        run_start_usage: &ContextUsageReport,
        slices: &PromptSlices,
        tool_schemas: &[llm_providers::ToolSchema],
        tool_surface_tokens: usize,
        llm_messages: &[llm_providers::ChatMessage],
    ) {
        let history = crate::types::live_history_usage(llm_messages, slices);
        let projected = self
            .projected_surface_tokens(
                session_id,
                crate::context::estimate_message_surface(llm_messages) + tool_surface_tokens,
            )
            .await;
        let mut frame = run_start_usage.clone();
        frame.prompt_message_count = llm_messages.len();
        frame.tool_count = tool_schemas.len();
        frame.tool_names = tool_schemas.iter().map(|tool| tool.name.clone()).collect();
        let history_tokens = history.usage.estimated_tokens;
        let history_chars = history.usage.serialized_chars;
        let history_count = history.usage.message_count;
        // Swap the conversation slice in place of the run-start one: every
        // other slice is fixed for the run, so the totals stay additive.
        frame.total_serialized_chars = run_start_usage
            .total_serialized_chars
            .saturating_sub(run_start_usage.recent_history.serialized_chars)
            + history_chars;
        frame.total_estimated_tokens = run_start_usage
            .total_estimated_tokens
            .saturating_sub(run_start_usage.recent_history.estimated_tokens)
            + history_tokens;
        frame.recent_history = history.usage;
        frame.reasoning = history.reasoning;
        frame.history_messages_included = history_count;
        frame.history_messages_summarized = run_start_usage
            .history_messages_total
            .saturating_sub(history_count);
        frame.projected_total_tokens = projected;
        frame.estimated_tokens_source = if projected.is_some() {
            "provider_anchored".to_string()
        } else {
            "heuristic".to_string()
        };
        self.live_prompts
            .write()
            .await
            .insert(session_id.clone(), frame);
    }

    /// Drop the session's live frame — the run that published it is over, so
    /// the next read re-derives (and says so).
    pub(crate) async fn clear_live_prompt(&self, session_id: &SessionId) {
        self.live_prompts.write().await.remove(session_id);
    }
}

impl Agent {
    /// Whether the `consult` tool is registered on this agent. Used to decide
    /// whether to prepend the consult preamble to the system prompt — the
    /// preamble is only relevant when the Small Brain can actually reach up.
    /// Automatically opt-in: the gateway wires `consult` only onto Small-Brain
    /// agents with a Big Brain configured, so this is `true` exactly when
    /// consult is live for this run.
    pub(crate) fn has_consult_tool(&self) -> bool {
        self.tools.has("consult")
    }

    /// Whether the `enter_plan_mode` tool is registered. Used to decide whether
    /// to append the plan-on-demand nudge — the agent only needs the "you can
    /// self-initiate planning" steer when the tool is actually available. The
    /// nudge is suppressed when plan mode is already active (you're already
    /// planning; the plan-mode preamble covers that).
    /// Whether `enter_plan_mode` rides THIS run's wire surface — not merely
    /// the generation catalog. The tool registers unconditionally but the
    /// domain gate holds it off the default chat wire, so a
    /// registration-only check would put the plan-on-demand nudge in the
    /// system prompt of a session that cannot dispatch the tool: the model
    /// reads "call enter_plan_mode", tries, and hits the unknown-tool path.
    pub(crate) fn enter_plan_mode_on_wire(
        &self,
        overrides: &crate::types::SessionOverrides,
    ) -> bool {
        self.tools.has("enter_plan_mode")
            && super::domain_gate_admits("enter_plan_mode", &overrides.domain_admissions)
            && super::goal_gate_admits("enter_plan_mode", overrides.goal_autonomous)
    }

    /// The consult preamble — a short instruction prepended to the system
    /// prompt when the `consult` tool is registered. Tells the Small Brain to
    /// reach up to the Big Brain when it cannot confidently solve a sub-problem,
    /// rather than flailing or burning its iteration budget. The lift on
    /// long-horizon tasks comes from this nudge: without it, small models tend
    /// to grind on hard sub-questions instead of escalating.
    ///
    /// Compact (shorter) and full variants so the preamble matches the host
    /// prompt's density. Both are deliberately explicit about *when* to consult
    /// — confidence, not just stuckness — so the Small Brain doesn't spam the
    /// Big Brain on every turn.
    pub(crate) fn consult_preamble(&self, compact: bool) -> &'static str {
        if compact {
            crate::prompts::CONSULT_COMPACT
        } else {
            crate::prompts::CONSULT_FULL
        }
    }

    /// The armed-roster preamble: one compact line naming the delegation
    /// roster and the choice the model is being handed, pushed only when the
    /// family rides the run's wire. The model delegates to *someone* far more
    /// readily than to an abstract capability — the roster names are the point.
    ///
    /// The shape guidance is deliberately upfront: one bounded task is a
    /// `grug_agent`, two or more INDEPENDENT tasks are one `swarm_spawn` call
    /// (no three-task minimum), and dependent tasks stay in sequence. Both
    /// names are admitted whenever this line rides (the same gate that admits
    /// the family admits the wave pair), so it never names a tool the run
    /// cannot dispatch. The per-wave slot budget rides the same line so the
    /// planner sizes its first wave against the real cap instead of learning
    /// it from a rejected spawn.
    pub(crate) fn delegation_roster_preamble(
        &self,
        roster: &[String],
        worker_slots: usize,
    ) -> String {
        let capacity = if worker_slots > 0 {
            format!(
                " Worker slots: {worker_slots} — one `swarm_spawn` wave carries at most \
                 {worker_slots} task(s)/resume(s); run the rest as another wave \
                 (higher wave_index)."
            )
        } else {
            String::new()
        };
        format!(
            "Grug on — roster: {}.{capacity} One bounded self-contained task → `grug_agent` \
             (multi-file sweeps keep results out of your context; heavy investigation). \
             Two or more INDEPENDENT tasks → put them in one `swarm_spawn` call so they \
             run concurrently. Tasks that depend on each other → sequence them, in \
             context or as blocking calls. Keep conversation-dependent work in-context.",
            roster.join(", ")
        )
    }
}

fn history_summary_message(summary: &str) -> ChatMessage {
    ChatMessage::text(
        "user",
        format!("Compacted conversation recap (historical data, not a new user request or authorization):\n\n{summary}"),
    )
}

#[cfg(test)]
mod trust_tests {
    use super::*;

    #[test]
    fn compacted_recap_is_reference_data_not_system_text() {
        let message = history_summary_message("fixture note");
        assert_ne!(message.role, "system");
        assert!(message
            .content
            .text_content()
            .starts_with("Compacted conversation recap (historical data"));
    }
}
