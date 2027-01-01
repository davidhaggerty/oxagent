//! Public OxLoop entrypoints: the family of process_message
//! permutations (route context / bindings / attachments /
//! streaming / trajectory emitters) delegating into the shared
//! reasoning loop.

use super::*;

/// The transcript row a send persists as. Harness-channel sends are not
/// operator words: they persist as system notes — the first line is the
/// divider the desktop renders — so a goal iteration boundary and a
/// force-loaded skill directive never read as chat from the user. The model
/// still receives the full directive as the run's current turn either way;
/// only the persisted row's role changes.
///
/// `origin` is send provenance the client declared (`continue` = a
/// client-initiated continuation nudge); it stamps user rows only — a
/// system note is the loop's own voice and never carries a client-send
/// origin, so a forwarded harness turn cannot wear nudge styling.
fn transcript_row_for_send(
    channel: &str,
    user_message: &str,
    attachments: &[MessageAttachment],
    origin: Option<&str>,
) -> Message {
    let mut row = if is_harness_channel(channel) {
        Message::system(user_message)
    } else {
        Message::user_with_attachments(user_message, attachments.to_vec())
    };
    if row.role == MessageRole::User {
        row.origin = origin.map(str::to_string);
    }
    row
}

/// Harness channels: turns the loop authors itself (goal continuations, a
/// `/skill` force-load) rather than turns the operator typed. One predicate so
/// every send path agrees on which rows are the loop's own voice.
fn is_harness_channel(channel: &str) -> bool {
    channel == shared::goal::GOAL_CHANNEL || channel == skills::SKILL_CHANNEL
}

impl Agent {
    /// Process a user message and generate a response
    pub async fn process_message(
        &self,
        session_id: SessionId,
        user_message: &str,
        channel: &str,
        user_id: Option<&str>,
        origin: Option<&str>,
    ) -> Result<AgentResponse> {
        self.process_message_with_route_context(
            session_id,
            user_message,
            channel,
            user_id,
            None,
            origin,
        )
        .await
    }

    pub async fn process_message_with_route_context(
        &self,
        session_id: SessionId,
        user_message: &str,
        channel: &str,
        user_id: Option<&str>,
        route_context: Option<AgentRouteContext>,
        origin: Option<&str>,
    ) -> Result<AgentResponse> {
        self.process_message_with_attachments_and_route_context(
            session_id,
            user_message,
            &[],
            channel,
            user_id,
            route_context,
            origin,
        )
        .await
    }

    /// Process a text message with immutable, run-scoped runtime bindings.
    /// The regular entry points remain available for embedded/test callers;
    /// hosts that own a runtime generation should use this method.
    pub async fn process_message_with_bindings(
        &self,
        session_id: SessionId,
        user_message: &str,
        channel: &str,
        user_id: Option<&str>,
        bindings: RunBindings,
        origin: Option<&str>,
    ) -> Result<AgentResponse> {
        self.process_message_with_bindings_and_route_context(
            session_id,
            user_message,
            channel,
            user_id,
            None,
            bindings,
            origin,
        )
        .await
    }

    /// Process text or attachments with immutable, run-scoped bindings.
    /// Hosts use this variant when a non-streaming turn still needs runtime
    /// extensions such as Consult or cancellation.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn process_message_with_attachments_and_bindings(
        &self,
        session_id: SessionId,
        user_message: &str,
        attachments: &[MessageAttachment],
        channel: &str,
        user_id: Option<&str>,
        route_context: Option<AgentRouteContext>,
        bindings: RunBindings,
        origin: Option<&str>,
    ) -> Result<AgentResponse> {
        self.process_message_with_attachments_and_route_context_and_bindings(
            session_id,
            user_message,
            attachments,
            channel,
            user_id,
            route_context,
            Some(bindings),
            origin,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn process_message_with_bindings_and_route_context(
        &self,
        session_id: SessionId,
        user_message: &str,
        channel: &str,
        user_id: Option<&str>,
        route_context: Option<AgentRouteContext>,
        bindings: RunBindings,
        origin: Option<&str>,
    ) -> Result<AgentResponse> {
        self.process_message_with_attachments_and_route_context_and_bindings(
            session_id,
            user_message,
            &[],
            channel,
            user_id,
            route_context,
            Some(bindings),
            origin,
        )
        .await
    }

    /// Process a user message with persisted file attachments.
    pub async fn process_message_with_attachments(
        &self,
        session_id: SessionId,
        user_message: &str,
        attachments: &[MessageAttachment],
        channel: &str,
        user_id: Option<&str>,
        origin: Option<&str>,
    ) -> Result<AgentResponse> {
        self.process_message_with_attachments_and_route_context(
            session_id,
            user_message,
            attachments,
            channel,
            user_id,
            None,
            origin,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn process_message_with_attachments_and_route_context(
        &self,
        session_id: SessionId,
        user_message: &str,
        attachments: &[MessageAttachment],
        channel: &str,
        user_id: Option<&str>,
        route_context: Option<AgentRouteContext>,
        origin: Option<&str>,
    ) -> Result<AgentResponse> {
        self.process_message_with_attachments_and_route_context_and_bindings(
            session_id,
            user_message,
            attachments,
            channel,
            user_id,
            route_context,
            None,
            origin,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn process_message_with_attachments_and_route_context_and_bindings(
        &self,
        session_id: SessionId,
        user_message: &str,
        attachments: &[MessageAttachment],
        channel: &str,
        user_id: Option<&str>,
        route_context: Option<AgentRouteContext>,
        bindings: Option<RunBindings>,
        origin: Option<&str>,
    ) -> Result<AgentResponse> {
        let prepared = self
            .prepare_attachment_turn(&session_id, user_message, attachments, channel, origin)
            .await?;
        self.run_prepared_prompt(
            PromptRunRequest {
                session_id: &session_id,
                user_message,
                channel,
                user_id,
                route_context,
                bindings,
            },
            prepared,
            crate::activity::ActivityEmitter::none(),
        )
        .await
        .map(|(response, _)| response)
    }

    /// Streaming twin of
    /// [`Self::process_message_with_attachments_and_route_context_and_bindings`]:
    /// identical prompt build, transcript append, and OxLoop execution — but
    /// the model turn is consumed through [`StreamingTurn`], the same
    /// `chat_stream` wire behavior as a chat turn, and the operator's
    /// post-run hook still fires on a terminal cell. Thinking-style providers
    /// (GLM 5.3 observed) can hold a whole-response completion for minutes
    /// with no bytes on the socket, where a streaming request keeps chunks
    /// flowing — a scored cell must not hang where the same profile's chat
    /// session succeeds. The activity emitter stays a no-op: cells publish
    /// liveness through the OxLoop event sink, not the chat activity rail.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn process_message_with_attachments_and_route_context_and_bindings_streaming(
        &self,
        session_id: SessionId,
        user_message: &str,
        attachments: &[MessageAttachment],
        channel: &str,
        user_id: Option<&str>,
        route_context: Option<AgentRouteContext>,
        bindings: Option<RunBindings>,
        origin: Option<&str>,
    ) -> Result<AgentResponse> {
        let prepared = self
            .prepare_attachment_turn(&session_id, user_message, attachments, channel, origin)
            .await?;
        let (response, trajectory) = self
            .run_prepared_prompt_streaming(
                PromptRunRequest {
                    session_id: &session_id,
                    user_message,
                    channel,
                    user_id,
                    route_context,
                    bindings,
                },
                prepared,
                // A caller-side sink always wins; the cell has none, so it
                // falls back to the pool's bound sink and streams its
                // liveness frames instead of dropping them.
                self.session_activity_emitter(
                    &session_id,
                    self.shared_activity_sink()
                        .await
                        .unwrap_or_else(crate::activity::noop_activity_sink),
                ),
            )
            .await?;
        self.fire_post_run_hook(&trajectory).await;
        Ok(response)
    }

    /// An activity emitter scoped to one session with no parent or swarm
    /// routing — the shape a chat send and a benchmark cell share, where the
    /// stream's own frames already carry what the activity rail needs. A swarm
    /// child passes its orchestrator-built emitter instead, so its tool events
    /// stay routed to the child's slot under the parent run.
    fn session_activity_emitter(
        &self,
        session_id: &SessionId,
        sink: crate::ActivitySink,
    ) -> crate::activity::ActivityEmitter {
        // The run id isn't known until start_oxloop_run; run_reasoning_loop
        // re-stamps the emitter context, so the sink and session id are all
        // this needs.
        crate::activity::ActivityEmitter::new(
            sink,
            crate::activity::ActivityContext {
                session_id: Arc::from(session_id.as_str()),
                run_id: Arc::from(""),
                parent_session_id: None,
                swarm: None,
            },
        )
    }

    /// Prompt build and transcript append shared by the attachments
    /// entrypoints; the callers differ only in the turn source they run and
    /// what they do with the trajectory.
    async fn prepare_attachment_turn(
        &self,
        session_id: &SessionId,
        user_message: &str,
        attachments: &[MessageAttachment],
        channel: &str,
        origin: Option<&str>,
    ) -> Result<PreparedPrompt> {
        debug!(session = %session_id, channel = %channel, "Processing message");

        let inline_images_enabled = self.config.agent.inline_images;

        let image_count = attachments
            .iter()
            .filter(|a| a.kind == AttachmentKind::Image)
            .count();
        if image_count > 0 {
            if !inline_images_enabled {
                return Err(Error::Agent(
                    "Image attachments require agent.inline_images = true".to_string(),
                ));
            }
            info!(
                session = %session_id,
                image_count = image_count,
                "Images will be embedded directly in the model input"
            );
        }

        let workspace = self.session_workspace(session_id).await;
        let media = self.turn_media(&workspace, attachments, inline_images_enabled)?;
        let prompt_text = augment_current_user_message(
            &workspace,
            user_message,
            attachments,
            !media.images.is_empty(),
            !media.audio.is_empty(),
        );
        let prepared = if media.is_empty() {
            let request = PromptBuildRequest {
                session_id,
                prompt_message: &prompt_text,
                routing_text: user_message,
                inline_images_attached: false,
                frozen_stable_workspace_brief: None,
                goal_run: channel == shared::goal::GOAL_CHANNEL,
            };
            self.prepare_text_prompt(request).await?
        } else {
            let request = PromptBuildRequest {
                session_id,
                prompt_message: &prompt_text,
                routing_text: user_message,
                inline_images_attached: true,
                frozen_stable_workspace_brief: None,
                goal_run: channel == shared::goal::GOAL_CHANNEL,
            };
            self.prepare_multimodal_prompt(request, &media).await?
        };

        // Add current user message
        let row = transcript_row_for_send(channel, user_message, attachments, origin);
        self.memory.append_message(session_id, row).await;
        Ok(prepared)
    }

    /// Same prompt shape and OxLoop execution as
    /// [`process_message_with_attachments_and_route_context`], but returns the
    /// full [`TrajectoryRecord`] alongside the final response.
    ///
    /// Same as [`process_message_returning_trajectory_with_emitter`] — this is
    /// the seam the Grug Swarm orchestrator (`crates/swarm`) calls when a Big
    /// Brain delegates a task to a small-Brain (Grug) child agent: it needs
    /// every step's tool calls, tool results, and token counts so the parent
    /// can integrate the child's full trajectory, not just the final text.
    /// Persisted to SQLite exactly like the non-trajectory path — the audit
    /// writes happen inside `run_prepared_prompt`.
    #[allow(clippy::too_many_arguments)]
    pub async fn process_message_returning_trajectory_with_emitter(
        &self,
        session_id: SessionId,
        user_message: &str,
        attachments: &[MessageAttachment],
        channel: &str,
        user_id: Option<&str>,
        route_context: Option<AgentRouteContext>,
        emitter: crate::activity::ActivityEmitter,
        origin: Option<&str>,
    ) -> Result<(AgentResponse, TrajectoryRecord)> {
        let workspace = self.session_workspace(&session_id).await;
        let media = self.turn_media(&workspace, attachments, self.config.agent.inline_images)?;
        let prompt_text = augment_current_user_message(
            &workspace,
            user_message,
            attachments,
            !media.images.is_empty(),
            !media.audio.is_empty(),
        );
        let prepared = if media.is_empty() {
            let request = PromptBuildRequest {
                session_id: &session_id,
                prompt_message: &prompt_text,
                routing_text: user_message,
                inline_images_attached: false,
                frozen_stable_workspace_brief: None,
                goal_run: channel == shared::goal::GOAL_CHANNEL,
            };
            self.prepare_text_prompt(request).await?
        } else {
            let request = PromptBuildRequest {
                session_id: &session_id,
                prompt_message: &prompt_text,
                routing_text: user_message,
                inline_images_attached: true,
                frozen_stable_workspace_brief: None,
                goal_run: channel == shared::goal::GOAL_CHANNEL,
            };
            self.prepare_multimodal_prompt(request, &media).await?
        };
        let row = transcript_row_for_send(channel, user_message, attachments, origin);
        self.memory.append_message(&session_id, row).await;
        self.run_prepared_prompt(
            PromptRunRequest {
                session_id: &session_id,
                user_message,
                channel,
                user_id,
                route_context,
                bindings: None,
            },
            prepared,
            emitter,
        )
        .await
    }

    /// Streaming twin of
    /// [`process_message_returning_trajectory_with_emitter_and_bindings`]: the
    /// same prompt build, transcript append, and trajectory capture, but the
    /// model turn comes through [`StreamingTurn`].
    ///
    /// A child run must stream for one concrete reason: a thinking-style
    /// provider (mimo, GLM) delivers its reasoning as `chat_stream` deltas, and
    /// a whole-response `chat` call returns none of it — so every delegated
    /// child persisted a transcript with tool rows and no thinking at all, and
    /// the operator opening a child saw work with no visible reasoning. The
    /// streaming turn source accumulates those deltas into the turn it
    /// persists, so the child's reasoning lands in its own transcript.
    ///
    /// The caller's emitter rides through unchanged: a swarm child's tool
    /// events stay stamped with its `SwarmChildRef` and route to its slot
    /// under the parent run, exactly as on the whole-turn path.
    #[allow(clippy::too_many_arguments)]
    pub async fn process_message_returning_trajectory_streaming_with_emitter_and_bindings(
        &self,
        session_id: SessionId,
        user_message: &str,
        attachments: &[MessageAttachment],
        channel: &str,
        user_id: Option<&str>,
        route_context: Option<AgentRouteContext>,
        emitter: crate::activity::ActivityEmitter,
        bindings: Option<RunBindings>,
        origin: Option<&str>,
    ) -> Result<(AgentResponse, TrajectoryRecord)> {
        let prepared = self
            .prepare_attachment_turn(&session_id, user_message, attachments, channel, origin)
            .await?;
        self.run_prepared_prompt_streaming(
            PromptRunRequest {
                session_id: &session_id,
                user_message,
                channel,
                user_id,
                route_context,
                bindings,
            },
            prepared,
            emitter,
        )
        .await
    }

    /// Bindings-aware variant of
    /// [`process_message_returning_trajectory_with_emitter`]: identical except
    /// it threads an optional [`RunBindings`] (carrying a `CancellationToken`)
    /// into the OxLoop so an operator cancel or a lost lease interrupts the
    /// in-flight turn within one iteration. Used by swarm
    /// child runs via [`AgentPool::run_to_trajectory_swarm`].
    #[allow(clippy::too_many_arguments)]
    pub async fn process_message_returning_trajectory_with_emitter_and_bindings(
        &self,
        session_id: SessionId,
        user_message: &str,
        attachments: &[MessageAttachment],
        channel: &str,
        user_id: Option<&str>,
        route_context: Option<AgentRouteContext>,
        emitter: crate::activity::ActivityEmitter,
        bindings: Option<RunBindings>,
        origin: Option<&str>,
    ) -> Result<(AgentResponse, TrajectoryRecord)> {
        let workspace = self.session_workspace(&session_id).await;
        let media = self.turn_media(&workspace, attachments, self.config.agent.inline_images)?;
        let prompt_text = augment_current_user_message(
            &workspace,
            user_message,
            attachments,
            !media.images.is_empty(),
            !media.audio.is_empty(),
        );
        let prepared = if media.is_empty() {
            let request = PromptBuildRequest {
                session_id: &session_id,
                prompt_message: &prompt_text,
                routing_text: user_message,
                inline_images_attached: false,
                frozen_stable_workspace_brief: None,
                goal_run: channel == shared::goal::GOAL_CHANNEL,
            };
            self.prepare_text_prompt(request).await?
        } else {
            let request = PromptBuildRequest {
                session_id: &session_id,
                prompt_message: &prompt_text,
                routing_text: user_message,
                inline_images_attached: true,
                frozen_stable_workspace_brief: None,
                goal_run: channel == shared::goal::GOAL_CHANNEL,
            };
            self.prepare_multimodal_prompt(request, &media).await?
        };
        let row = transcript_row_for_send(channel, user_message, attachments, origin);
        self.memory.append_message(&session_id, row).await;
        self.run_prepared_prompt(
            PromptRunRequest {
                session_id: &session_id,
                user_message,
                channel,
                user_id,
                route_context,
                bindings,
            },
            prepared,
            emitter,
        )
        .await
    }

    /// Streaming variant of `process_message_with_attachments_and_route_context`:
    /// builds the prompt the same way but routes it through
    /// `run_prepared_prompt_streaming`, which forwards each content delta to the
    /// agent's `stream_token_sink` (set by the gateway before calling).
    #[allow(clippy::too_many_arguments)]
    pub async fn process_message_streaming(
        &self,
        session_id: SessionId,
        user_message: &str,
        attachments: &[MessageAttachment],
        channel: &str,
        user_id: Option<&str>,
        route_context: Option<AgentRouteContext>,
        activity_sink: crate::ActivitySink,
        origin: Option<&str>,
    ) -> Result<AgentResponse> {
        self.process_message_streaming_with_bindings(
            session_id,
            user_message,
            attachments,
            channel,
            user_id,
            route_context,
            None,
            activity_sink,
            origin,
        )
        .await
    }

    /// Streaming text/attachment turn with immutable run-scoped bindings.
    #[allow(clippy::too_many_arguments)]
    pub async fn process_message_streaming_with_bindings(
        &self,
        session_id: SessionId,
        user_message: &str,
        attachments: &[MessageAttachment],
        channel: &str,
        user_id: Option<&str>,
        route_context: Option<AgentRouteContext>,
        bindings: Option<RunBindings>,
        activity_sink: crate::ActivitySink,
        origin: Option<&str>,
    ) -> Result<AgentResponse> {
        debug!(session = %session_id, channel = %channel, "Processing message (streaming)");

        let inline_images_enabled = self.config.agent.inline_images;
        let workspace = self.session_workspace(&session_id).await;
        let media = self.turn_media(&workspace, attachments, inline_images_enabled)?;
        let prompt_text = augment_current_user_message(
            &workspace,
            user_message,
            attachments,
            !media.images.is_empty(),
            !media.audio.is_empty(),
        );
        let prepared = if media.is_empty() {
            let request = PromptBuildRequest {
                session_id: &session_id,
                prompt_message: &prompt_text,
                routing_text: user_message,
                inline_images_attached: false,
                frozen_stable_workspace_brief: None,
                goal_run: channel == shared::goal::GOAL_CHANNEL,
            };
            self.prepare_text_prompt(request).await?
        } else {
            let request = PromptBuildRequest {
                session_id: &session_id,
                prompt_message: &prompt_text,
                routing_text: user_message,
                inline_images_attached: true,
                frozen_stable_workspace_brief: None,
                goal_run: channel == shared::goal::GOAL_CHANNEL,
            };
            self.prepare_multimodal_prompt(request, &media).await?
        };

        let row = transcript_row_for_send(channel, user_message, attachments, origin);
        self.memory.append_message(&session_id, row).await;
        self.run_prepared_prompt_streaming(
            PromptRunRequest {
                session_id: &session_id,
                user_message,
                channel,
                user_id,
                route_context,
                bindings,
            },
            prepared,
            self.session_activity_emitter(&session_id, activity_sink),
        )
        .await
        .map(|(response, _trajectory)| response)
    }
    // ---- prepared-prompt entries ----

    /// Non-streaming entry point: builds a [`WholeTurn`] (one `chat` call per
    /// iteration, real token usage) and delegates to [`run_reasoning_loop`].
    /// Returns the final response and the full trajectory.
    pub(crate) async fn run_prepared_prompt(
        &self,
        request: PromptRunRequest<'_>,
        prepared: PreparedPrompt,
        emitter: crate::activity::ActivityEmitter,
    ) -> Result<(AgentResponse, TrajectoryRecord)> {
        let llm = self.llm_for_session(request.session_id);
        let binding_cancellation = request
            .bindings
            .as_ref()
            .map(|bindings| bindings.cancellation.clone());
        let result = self
            .run_reasoning_loop(
                request,
                prepared,
                emitter,
                "swarm child",
                move |cancellation, _| {
                    Box::new(turn_source::WholeTurn {
                        text_cap_bytes: shared::output_guard::effective_text_cap(
                            self.config.agent.loop_config.turn_text_char_cap,
                        ),
                        llm,
                        cancellation: Arc::clone(cancellation),
                        binding_cancellation,
                        turn_deadline: self
                            .config
                            .agent
                            .loop_config
                            .max_turn_seconds
                            .map(std::time::Duration::from_secs),
                    })
                },
            )
            .await;
        // Post-run hook: every run that reaches a
        // terminal state through the loop fires the operator-configured
        // `[agent.loop] post_run_hook` command (sandboxed, best-effort —
        // see `tools::builtin::post_run`). Hard infrastructure errors (the
        // `Err` arm) skip it: there is no trajectory to report.
        if let Ok((_, trajectory)) = &result {
            self.fire_post_run_hook(trajectory).await;
        }
        result
    }

    /// Streaming variant of `run_prepared_prompt`: consumes the provider's
    /// `chat_stream` chunk-by-chunk and forwards each content delta to the
    /// `stream_token_sink`, so text appears in the UI as the model generates it.
    ///
    /// Tool-call handling mirrors the non-streaming path — the shared
    /// [`run_reasoning_loop`] owns the reasoning body; this entry point only
    /// supplies a [`StreamingTurn`] that emits `ContentDelta`/`ReasoningDelta`
    /// as chunks arrive. Only the **final** assistant turn streams its text;
    /// tool-intermediate content is not streamed. Cancellation is checked
    /// between chunks (inside `StreamingTurn`): a stop persists whatever
    /// partial text accumulated and marks the run `Cancelled`.
    ///
    /// Returns the final response and the trajectory. Chat surfaces discard
    /// the trajectory; the benchmark cell entry fires the operator's
    /// post-run hook with it, exactly as the non-streaming funnel did.
    pub(super) async fn run_prepared_prompt_streaming(
        &self,
        request: PromptRunRequest<'_>,
        prepared: PreparedPrompt,
        emitter: crate::activity::ActivityEmitter,
    ) -> Result<(AgentResponse, TrajectoryRecord)> {
        let llm = self.llm_for_session(request.session_id);
        let binding_cancellation = request
            .bindings
            .as_ref()
            .map(|bindings| bindings.cancellation.clone());
        let turn_deadline = self
            .config
            .agent
            .loop_config
            .max_turn_seconds
            .map(std::time::Duration::from_secs);
        self.run_reasoning_loop(
            request,
            prepared,
            emitter,
            "OxAgent",
            move |cancellation, emitter| {
                Box::new(turn_source::StreamingTurn {
                    text_cap_bytes: shared::output_guard::effective_text_cap(
                        self.config.agent.loop_config.turn_text_char_cap,
                    ),
                    llm: Arc::clone(&llm),
                    cancellation: Arc::clone(cancellation),
                    binding_cancellation: binding_cancellation.clone(),
                    emitter: emitter.clone(),
                    turn_deadline,
                    stream_waiting: turn_source::StreamWaitingPolicy::production(),
                })
            },
        )
        .await
    }

    /// Build the system prompt. Compact mode keeps the prompt short for small local models.
    pub(crate) fn build_system_prompt(&self, overrides: &SessionOverrides) -> String {
        let mut prompt = if overrides.compact_mode {
            self.build_compact_system_prompt(overrides)
        } else {
            self.build_full_system_prompt(overrides)
        };
        // Armed-roster preamble — rides only when the capability is real for
        // THIS run (the family on the wire AND a bound roster), so an
        // unarmed session pays nothing. Pushed before the goal-run early
        // return: it is capability info, not a posture arm, and a goal loop
        // delegates like any chat turn. The overridden-prompt path carries
        // the same line next to its consult preamble.
        if !overrides.delegation_roster.is_empty() {
            prompt.push_str("\n\n");
            prompt.push_str(&self.delegation_roster_preamble(
                &overrides.delegation_roster,
                overrides.delegation_worker_slots,
            ));
        }
        // Plan-mode preamble — prepended when the per-session `oxagent.plan_mode`
        // override is active. Tells the model it is read-only until it presents
        // a plan for approval. Prepended here (rather than in the compact/full
        // builders) because it depends on `overrides.plan_mode`, which those
        // builders don't receive; the dispatcher is the single site that has it.
        // The overridden-prompt path prepends it in `build_overridden_system_prompt`.
        // Goal runs are autonomous (`goal_autonomous`): neither arm of the
        // plan machinery applies — plan mode never engages and the
        // self-entry nudge would steer toward the tool the surface withholds.
        if overrides.goal_autonomous {
            return prompt;
        }
        if overrides.plan_mode {
            prompt = format!("{}\n\n{}", crate::prompts::PLAN_MODE_PREAMBLE, prompt);
        } else if self.enter_plan_mode_on_wire(overrides) {
            // The complement: the agent *can* self-initiate planning. Only when
            // the tool is registered and plan mode isn't already active (the
            // active-plan-mode preamble covers the in-plan case).
            prompt.push_str(crate::prompts::ENTER_PLAN_MODE_NUDGE);
        }
        prompt
    }

    /// Build the system prompt for the override case: the user's custom prompt
    /// fully replaces the built-in OxAgent preamble, but the dynamic tool list
    /// is still appended so tool use keeps working — small local models lean
    /// on the textual tool descriptions.
    ///
    /// The tool-list appendix mirrors the base prompt's heading style (compact
    /// vs full) so the UI preview and the live prompt stay consistent.
    pub(crate) fn build_overridden_system_prompt(
        &self,
        custom_prompt: &str,
        overrides: &SessionOverrides,
    ) -> String {
        let mut prompt = String::new();
        prompt.push_str(custom_prompt.trim());

        // Plan-mode preamble — prepended even under a custom system prompt so
        // the model knows it is read-only until its plan is approved. Mirrors
        // the dispatch in `build_system_prompt`. Goal runs are autonomous:
        // neither plan arm applies (see `build_system_prompt`).
        if overrides.goal_autonomous {
            // Skip both plan arms; the appendix below still renders.
        } else if overrides.plan_mode {
            prompt.push_str("\n\n");
            prompt.push_str(crate::prompts::PLAN_MODE_PREAMBLE);
        } else if self.enter_plan_mode_on_wire(overrides) {
            // The plan-on-demand nudge: the agent can self-initiate planning.
            // Suppressed when plan mode is already active (the preamble above
            // covers the in-plan case).
            prompt.push_str(crate::prompts::ENTER_PLAN_MODE_NUDGE);
        }

        // Consult preamble — prepended only when the Small Brain can actually
        // reach up, even under a custom system prompt. Without this, a Small
        // Brain running under a custom prompt would never be nudged to consult.
        // Uses the compact variant to stay consistent with the override's
        // typically terse style.
        if self.has_consult_tool() {
            prompt.push_str("\n\n");
            prompt.push_str(self.consult_preamble(true));
        }

        // Armed-roster preamble — same rule as the consult preamble: it rides
        // only when the capability is real for THIS run (the family on the
        // wire AND a bound roster), so an unarmed session pays nothing. The
        // roster names are the adoption lever; the sentence is a reminder,
        // not new contract.
        if !overrides.delegation_roster.is_empty() {
            prompt.push_str("\n\n");
            prompt.push_str(&self.delegation_roster_preamble(
                &overrides.delegation_roster,
                overrides.delegation_worker_slots,
            ));
        }

        // Tool appendix. Heading matches the base prompt's style for the mode.
        // Capable models get the distilled one-line index (the full description
        // + parameters already ship in the structured tools field); compact
        // mode keeps the full prose, which small local models lean on.
        // Filtered by the same per-session swarm gate as the wire surface.
        prompt.push_str("\n\n");
        prompt.push_str(self.tool_list_heading(overrides));
        if overrides.image_turn_vision_only {
            prompt.push_str(crate::prompts::VISION_ONLY_TOOL_INDEX);
            prompt.push('\n');
        } else {
            for schema in self
                .tools
                .schemas()
                .iter()
                .filter(|schema| {
                    swarm_gate_admits(
                        &schema.name,
                        overrides.swarm_tools,
                        overrides.grug_surface,
                        !self.config.agent.loop_config.domain_tools_on_demand,
                    )
                })
                .filter(|schema| domain_gate_admits(&schema.name, &overrides.domain_admissions))
                .filter(|schema| goal_gate_admits(&schema.name, overrides.goal_autonomous))
            {
                prompt.push_str(&format!(
                    "{}\n",
                    self.tool_line(schema, overrides.compact_mode)
                ));
            }
        }

        prompt.trim_end().to_string()
    }

    /// Whether this turn is a pure single-shot vision turn: an image is
    /// attached AND the cell's benchmark task persisted
    /// `allow_tools_on_image_turns = 0` (the runtime-scoped copy on
    /// `config.agent`). One helper so the wire surface, the system-prompt tool
    /// index, and dispatch all resolve the same answer — an image is context,
    /// not a restriction, so this is off unless a scored task asked for it.
    pub(crate) fn image_turn_is_vision_only(&self, inline_images_attached: bool) -> bool {
        inline_images_attached && !self.config.agent.allow_tools_on_image_turns
    }

    pub(crate) fn build_tool_schemas(
        &self,
        inline_images_attached: bool,
        swarm_tools: bool,
        grug_surface: GrugSurface,
        domain_admissions: &HashSet<String>,
        goal_autonomous: bool,
        git_workspace: bool,
    ) -> Vec<ToolSchema> {
        let vision_only = self.image_turn_is_vision_only(inline_images_attached);
        let tool_names = if vision_only {
            Vec::new()
        } else {
            self.tools.names()
        };

        tool_names
            .into_iter()
            // Per-session swarm gate: the delegation family (`grug_agent`,
            // wave pair, channel) leaves the wire surface — and with it the
            // cached prefix — unless the session explicitly enabled the mode
            // (launch stamp or the pill's On) or the run is a scored harness
            // cell whose scoped config owns the surface. Dispatch rejects
            // calls by the same run-start surface, so the model can't reach a
            // hidden tool.
            .filter(|name| {
                swarm_gate_admits(
                    name,
                    swarm_tools,
                    grug_surface,
                    !self.config.agent.loop_config.domain_tools_on_demand,
                )
            })
            // Per-session domain gate: domain-scoped tools (benchmark trio,
            // router_probe, canvas, recall, summarize) ride the surface only
            // once admitted — keyword match on the send or a persisted
            // admission. Dispatch rejects by the same run-start surface, so
            // a hidden tool stays unreachable until one of those admits it.
            .filter(|name| domain_gate_admits(name, domain_admissions))
            // Goal-autonomy gate: the loop-parking pair (`enter_plan_mode`,
            // `question`) stays off a goal-driven run's surface entirely.
            .filter(|name| goal_gate_admits(name, goal_autonomous))
            // Repo-index conditioning: the family only rides a git-repo
            // session's surface.
            .filter(|name| repo_index_gate_admits(name, git_workspace))
            .filter_map(|name| {
                self.tools.get(&name).map(|tool| {
                    let schema = tool.schema();
                    // Tier A of the progressive-disclosure plan (PC-11): the
                    // wire carries the one-line summary, not the full prose
                    // contract — the full text is delivered with the tool's
                    // first result instead of riding every request for every
                    // tool. Exception: the delegation family under the
                    // Subagents pill (`GrugSurface::On`) — an armed chat has
                    // no planner brief, so without the full text the model
                    // never learns what the family is for and Tier B never
                    // fires. See `GRUG_FULL_CONTRACT_TOOLS` for the member
                    // list and why `swarm_spawn` stays distilled.
                    let description = if grug_surface == GrugSurface::On
                        && GRUG_FULL_CONTRACT_TOOLS.contains(&schema.name.as_str())
                    {
                        schema.description.clone()
                    } else {
                        schema.short_line().to_string()
                    };
                    ToolSchema {
                        name: schema.name,
                        description,
                        parameters: schema.parameters,
                    }
                })
            })
            .collect()
    }
}
