//! Tool-execution helpers: prompt→tools selection, history spool
//! paths, context usage logging, progress heuristics, inspection
//! gating, the tool dispatch pipeline, audit footers, and run-audit
//! persistence.

use super::*;

/// The approval broker a `Parallel` wave call is given: it refuses every request
/// instead of floating one.
///
/// A wave runs several calls at once, so a tool that asked for an approval there
/// would put two floaters on screen whose answers arrive in an order the model
/// cannot observe — and every wave tool is supposed to be a pure read, which
/// needs no approval at all. A request is therefore a misclassification, and it
/// fails the call loudly rather than queuing beside a sibling's.
#[derive(Debug)]
struct WaveApprovalRefusal;

#[async_trait::async_trait]
impl ToolApprovalBroker for WaveApprovalRefusal {
    async fn request_command_approval(
        &self,
        approval: shared::types::AgentCommandApproval,
    ) -> Result<shared::types::AgentCommandApproval> {
        Err(shared::error::Error::Tool(format!(
            "Refused: this `{}` call ran inside a parallel read wave, which cannot float an \
             approval. A read-only tool must not request one — re-issue it alone in its own turn.",
            approval.tool_name
        )))
    }
}

impl Agent {
    /// A tool call is the loop's last unbounded await. The provider fetch is
    /// bounded by `max_turn_seconds`, an approval wait watches the run token,
    /// and the pause gate is a `select!` — but a tool future that never
    /// resolved (a wedged child process, a stuck client read) held the whole
    /// run open after the operator's Stop had already fired the token: the
    /// supervisor reported the run cancelled while the turn kept sitting
    /// inside the tool, and every later Stop in that thread queued a message
    /// nobody would ever deliver. Racing the token abandons the tool future
    /// (`None`) so the caller can surface the cancel as a cancelled run
    /// instead of a tool failure the model would retry.
    async fn await_tool_call<F>(
        cancellation: Option<&tokio_util::sync::CancellationToken>,
        call: F,
    ) -> Option<Result<ToolResult>>
    where
        F: std::future::Future<Output = Result<ToolResult>>,
    {
        let cancelled = async {
            match cancellation {
                Some(token) => token.cancelled().await,
                // No run binding (CLI, benchmark cells): nothing to race.
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            biased;
            () = cancelled => None,
            result = call => Some(result),
        }
    }

    pub(crate) async fn workspace_action_expected(
        &self,
        session_id: &SessionId,
        routing_text: &str,
        inline_images_attached: bool,
        workspace_brief_present: bool,
        tool_schemas: &[ToolSchema],
    ) -> bool {
        let project_session = self.session_has_project_root(session_id).await;
        workspace_action_expected(
            self.config.agent.tool_use_policy,
            routing_text,
            inline_images_attached,
            project_session,
            workspace_brief_present,
            tool_schemas,
        )
    }

    /// Where the full text of a truncated tool result is spooled so the model
    /// can `read` what was denied: `<workspace>/.oxagent/spool/<session>/<name>.txt`.
    /// Named by the tool call id when present (readable, unique per call);
    /// older tool results without a call id fall back to a content hash so
    /// repeated renders stay idempotent. The pointer text in the truncation
    /// marker is the workspace-relative path, which the `read` tool resolves.
    pub(crate) fn tool_spool_path(
        workspace: &Path,
        session_id: &SessionId,
        msg: &Message,
    ) -> PathBuf {
        let name = msg.tool_call_id.clone().unwrap_or_else(|| {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            msg.content.hash(&mut hasher);
            format!("{:016x}", hasher.finish())
        });
        workspace
            .join(".oxagent")
            .join("spool")
            .join(session_id)
            .join(format!("{name}.txt"))
    }

    /// The persisted transcript row for a tool result carries the wire view:
    /// the same `max_tool_output_chars` bound the compiled request serves,
    /// head+tail bridged, with the full output spooled at persist time —
    /// `compile_history` only spools when it later truncates a row, so without
    /// this a run dying before the next context build would leave the bound
    /// text as the only copy. Later compiles then find nothing to truncate or
    /// re-spool (the row already fits), and the current turn sees the same
    /// head+tail shape history will serve, spool pointer included.
    pub(crate) async fn persist_tool_result_view(
        &self,
        session_id: &SessionId,
        tool_call_id: &str,
        tool_name: &str,
        full: String,
        max_chars: usize,
    ) -> String {
        if full.chars().count() <= max_chars {
            return full;
        }
        let workspace = self.session_workspace(session_id).await;
        let spool = if self.config.agent.loop_config.tool_result_spool {
            let path = workspace
                .join(".oxagent")
                .join("spool")
                .join(session_id)
                .join(format!("{tool_call_id}.txt"));
            if !path.exists() {
                if let Err(error) = std::fs::create_dir_all(path.parent().unwrap_or(&workspace)) {
                    tracing::warn!(?error, session = %session_id, "failed to create tool spool dir");
                } else if let Err(error) = std::fs::write(&path, &full) {
                    tracing::warn!(?error, session = %session_id, "failed to spool truncated tool output");
                } else {
                    super::support::prune_spool_dir(
                        path.parent().unwrap_or(&workspace),
                        self.config.agent.loop_config.spool_retention,
                    );
                }
            }
            // Advertise the spool only when the file is really on disk: a
            // truncation notice naming a missing path sends the model after
            // output it can never read (dsh's spill policy keeps the
            // original content visible when recovery fails — here the
            // head+tail slice plus an honest marker is the equivalent).
            path.exists().then_some(path)
        } else {
            None
        };
        truncate_tool_output(&full, max_chars, spool, &workspace, Some(tool_name))
    }

    pub(crate) fn log_context_usage(&self, usage: &ContextUsageReport) {
        debug!(
            session = %usage.session_id,
            prompt_messages = usage.prompt_message_count,
            tool_count = usage.tool_count,
            total_tokens_est = usage.total_estimated_tokens,
            system_tokens_est = usage.system_prompt.estimated_tokens,
            custom_system_prompt_tokens_est = usage.custom_system_prompt.estimated_tokens,
            summary_tokens_est = usage.history_summary.estimated_tokens,
            brief_tokens_est = usage.session_brief.estimated_tokens,
            workspace_tokens_est = usage.workspace_brief.estimated_tokens,
            history_tokens_est = usage.recent_history.estimated_tokens,
            reasoning_tokens_est = usage.reasoning.estimated_tokens,
            user_tokens_est = usage.current_user.estimated_tokens,
            tool_schema_tokens_est = usage.tool_schemas.estimated_tokens,
            history_messages_total = usage.history_messages_total,
            history_messages_included = usage.history_messages_included,
            history_messages_summarized = usage.history_messages_summarized,
            history_tool_messages_truncated = usage.history_tool_messages_truncated,
            "Prompt context usage"
        );
    }

    pub(crate) fn tool_call_makes_progress(&self, tool_call: &ToolCall) -> bool {
        self.tool_name_makes_progress(&tool_call.name)
            && (tool_call.name != "process_exec" || process_exec_makes_progress(tool_call))
    }

    pub(crate) fn tool_name_makes_progress(&self, tool_name: &str) -> bool {
        is_progress_tool_name(tool_name, self.tools.is_mutation(tool_name))
    }

    /// After repeated inspection, remove read-only tools from the next model
    /// call instead of relying on another prose warning. The next call must be
    /// a concrete progress action: a workspace mutation, a focused test or
    /// other mutating process command, or an armed delegation/consult request.
    /// After that action succeeds the normal tool surface returns so the model
    /// can inspect and verify the diff.
    pub(crate) fn action_phase_tool_schemas(&self, schemas: &[ToolSchema]) -> Vec<ToolSchema> {
        schemas
            .iter()
            .filter(|schema| {
                self.tool_name_makes_progress(&schema.name)
                    || is_action_phase_tool_name(&schema.name)
            })
            .cloned()
            .collect()
    }

    pub(crate) async fn reject_inspection_only_calls(
        &self,
        session_id: &SessionId,
        tool_calls: Vec<ToolCall>,
        emitter: &crate::activity::ActivityEmitter,
    ) -> Vec<(ToolCall, ToolResult, shared::types::ToolCallTiming)> {
        let message = crate::prompts::INSPECTION_BLOCKED_RESULT.trim();
        let mut results = Vec::with_capacity(tool_calls.len());
        for tool_call in tool_calls {
            emitter.emit(AgentActivity::ToolCompleted {
                tool_call_id: tool_call.id.clone(),
                tool_name: tool_call.name.clone(),
                summary: "inspection budget exhausted".to_string(),
                success: false,
                duration_ms: 0,
                arguments_json: Some(shared::activity::activity_evidence_preview(
                    &tool_call.arguments.to_string(),
                    shared::activity::ACTIVITY_EVIDENCE_MAX_CHARS,
                )),
                error: Some(message.to_string()),
                output_preview: None,
                exit_code: None,
            });
            // Blocked before dispatch: the call never ran, so its window is
            // the rejection instant rather than the iteration's.
            let blocked_at = chrono::Utc::now();
            results.push((
                tool_call.clone(),
                ToolResult {
                    tool_name: tool_call.name,
                    output: format!("Error: {message}"),
                    error: Some(message.to_string()),
                    data: None,
                },
                shared::types::ToolCallTiming {
                    tool_call_id: tool_call.id,
                    started_at: blocked_at,
                    finished_at: blocked_at,
                },
            ));
        }
        self.push_oxloop_event(
            session_id,
            OxLoopEvent::new(
                "oxloop.inspection.blocked",
                None,
                "Blocked another read-only turn after the inspection budget was exhausted",
            ),
        )
        .await;
        results
    }

    /// Apply each executed call's own measured window to its receipt row.
    ///
    /// The rows `FlightReceipt::from_agent_run` emits and the calls these
    /// steps carry are the same walk in the same order, so they advance
    /// together; the call id is checked on every row, so a row that is not
    /// the call its window was taken for keeps its null window instead of
    /// another call's cost.
    pub(super) fn stamp_receipt_call_windows(
        rows: &mut [memory::FlightToolCall],
        steps: &[TrajectoryStep],
    ) {
        let mut rows = rows.iter_mut();
        'steps: for step in steps {
            for call in &step.tool_calls {
                let Some(row) = rows.next() else {
                    break 'steps;
                };
                let Some(timing) = step
                    .tool_timings
                    .iter()
                    .find(|timing| timing.tool_call_id == call.id)
                else {
                    continue;
                };
                row.started_at = Some(timing.started_at);
                row.finished_at = Some(timing.finished_at);
            }
        }
    }

    /// Model-sent arguments occasionally arrive as a JSON-encoded string
    /// instead of an object (provider glitch or a hand-built call). Every
    /// tool schema is a top-level object, so a string that parses to an
    /// object is unambiguous — unwrap it and let the tool run; anything
    /// else passes through to the tool's own typed rejection.
    fn coerce_string_arguments(arguments: serde_json::Value) -> serde_json::Value {
        if let serde_json::Value::String(text) = &arguments {
            let trimmed = text.trim();
            if trimmed.starts_with('{') {
                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(trimmed) {
                    if parsed.is_object() {
                        return parsed;
                    }
                }
            }
        }
        arguments
    }

    /// Execute a single tool call.
    ///
    /// `emitter` forwards per-tool `ToolStarted`/`ToolCompleted` activity
    /// events (with bounded summaries and duration). It is a no-op for the
    /// non-streaming path (`ActivityEmitter::none()`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn execute_tool(
        &self,
        session_id: &SessionId,
        channel: &str,
        user_id: Option<&str>,
        tool_call: ToolCall,
        emitter: &crate::activity::ActivityEmitter,
        bindings: Option<&RunBindings>,
        plan_mode: bool,
        wave_parallel: bool,
    ) -> Result<ToolResult> {
        let tool_name = tool_call.name.clone();
        let tool_call_id = tool_call.id.clone();
        let Some(tool) = self.tools.get(&tool_name) else {
            // Defense in depth: the undeclared-tool gate in
            // `execute_tool_calls_ordered` normally intercepts unknown names
            // before dispatch, but if one slips through (schema/name drift),
            // surface the same model-visible recovery result instead of
            // failing the whole run.
            warn!(tool = %tool_name, "Tool not found in catalog");
            emitter.emit(AgentActivity::ToolCompleted {
                tool_call_id: tool_call_id.clone(),
                tool_name: tool_name.clone(),
                summary: format!("{tool_name} not available"),
                success: false,
                duration_ms: 0,
                arguments_json: Some(shared::activity::activity_evidence_preview(
                    &tool_call.arguments.to_string(),
                    shared::activity::ACTIVITY_EVIDENCE_MAX_CHARS,
                )),
                error: Some(format!("{tool_name} not available")),
                output_preview: None,
                exit_code: None,
            });
            return Ok(undeclared_tool_result(&tool_name, &self.tools.names()));
        };

        let workspace = self.session_workspace(session_id).await;
        let active_run_id = self
            .active_runs
            .read()
            .await
            .get(session_id)
            .map(|run| run.run_id.clone());
        let mut approved_command_prefixes = self
            .runtime_approved_command_prefixes
            .read()
            .await
            .get(session_id)
            .cloned()
            .unwrap_or_default();
        // Session-scoped "always allow" grants from RuntimeServices (survive
        // reloads), snapshotted into RunBindings at run launch.
        if let Some(bindings) = bindings {
            approved_command_prefixes.extend(bindings.approved_command_prefixes.iter().cloned());
        }
        let orchestrator = bindings.and_then(|bindings| bindings.swarm.clone());
        let consult_broker = bindings.and_then(|bindings| bindings.consult.clone());
        let router_probe_broker = bindings.and_then(|bindings| bindings.router_probe.clone());
        let benchmark_broker = bindings.and_then(|bindings| bindings.benchmark.clone());
        let benchmark_control_broker =
            bindings.and_then(|bindings| bindings.benchmark_control.clone());
        // Run-scoped policy (e.g. swarm `--approval`) outranks the session's
        // persisted override for the duration of this run.
        let approval_policy_override = bindings
            .and_then(|bindings| bindings.approval_policy_override)
            .or(self.session_approval_policy_override(session_id).await);
        let sandbox_mode_override = self.session_sandbox_mode_override(session_id).await;
        let additional_workspaces = self.session_additional_workspaces(session_id).await;
        // The run-scoped read-only clamp (a shared-tree Grug child's whole
        // world) rides the same `ToolContext::plan_mode` channel the plan-mode
        // clamp uses: sandbox read-only end to end, without arming the
        // runner's plan-approval gate (a child must return its digest, not
        // present a plan).
        let sandbox_clamp = bindings
            .map(|bindings| bindings.sandbox_read_only)
            .unwrap_or(false);
        let tool_plan_mode = plan_mode || sandbox_clamp;
        // The run's cancellation token, raced against the tool call below (see
        // `await_tool_call`): a tool whose future never resolves must not
        // outlive the operator's Stop.
        let run_cancellation = bindings.map(|bindings| bindings.cancellation.clone());
        // Live context-window snapshot for `get_context_remaining`: read from
        // the run's telemetry (as of the last iteration boundary) plus the
        // configured window. A per-call snapshot of four scalars. The scope
        // tokens (marginal under `BodyAfterPrefix`) are the count the
        // auto-compaction trigger actually compares against the budget, so
        // the tool's numbers match the trigger's.
        let cached_baseline = self
            .cached_prefix_tokens
            .read()
            .await
            .get(session_id)
            .copied();
        let token_limit_scope = self.config.agent.loop_config.token_limit_scope;
        let context_window =
            self.active_runs
                .read()
                .await
                .get(session_id)
                .map(|run| tools::ContextWindowStatus {
                    estimated_prompt_tokens: run.telemetry.estimated_prompt_tokens,
                    scope_estimated_tokens: crate::context::scope_tokens(
                        run.telemetry.estimated_prompt_tokens,
                        cached_baseline,
                        token_limit_scope,
                    ),
                    budget_tokens: run.telemetry.context_budget_tokens,
                    model_window_tokens: self.config.agent.loop_config.context_window_tokens,
                });
        // Context-pressure tier for this call, from the same live meter the
        // compaction trigger and the desktop ring read — same scoped-token
        // estimator, same budget, so a tool's tier can never disagree with the
        // ring. Per call, not per turn: a long turn's tool calls must see the
        // window they are actually filling. `Normal` outside a live run.
        let context_pressure = {
            let run = self.active_runs.read().await.get(session_id).cloned();
            run.map(|run| {
                let scope = crate::context::scope_tokens(
                    run.telemetry.estimated_prompt_tokens,
                    cached_baseline,
                    token_limit_scope,
                );
                let pressure = scope as f32 / run.telemetry.context_budget_tokens.max(1) as f32;
                shared::compaction::ContextPressure::from_fraction(pressure)
            })
            .unwrap_or_default()
        };
        // The session worker's background-job registry, created on first
        // `background: true` launch and shared by every later call (a job
        // outlives its run; the registry outlives them both).
        let process_jobs = self.session_process_jobs(session_id).await;
        let ctx = ToolContext {
            session_id: session_id.clone(),
            user_id: user_id.map(|s| s.to_string()),
            channel: channel.to_string(),
            workspace,
            config: Arc::clone(&self.config),
            run_id: active_run_id,
            tool_call_id: Some(tool_call_id.clone()),
            approved_command_prefixes,
            approval_broker: if wave_parallel {
                // A `Parallel` wave must never float an approval: two floaters
                // at once put two operator decisions on screen whose order the
                // model cannot observe, and every wave tool is supposed to be a
                // pure read anyway. A tool that asks here is misclassified, so
                // the request is refused loudly instead of queued beside a
                // sibling's.
                Some(Arc::new(WaveApprovalRefusal) as Arc<dyn ToolApprovalBroker>)
            } else {
                bindings
                    .and_then(|bindings| bindings.approval_broker.clone())
                    .or_else(|| {
                        Some(Arc::new(AgentApprovalBroker {
                            memory: Arc::clone(&self.memory),
                            active_runs: Arc::clone(&self.active_runs),
                            event_sink: Arc::clone(&self.oxloop_event_sink),
                            cancellations: Arc::clone(&self.cancellations),
                            run_cancellation: bindings.as_ref().map(|b| b.cancellation.clone()),
                            activity: emitter.clone(),
                        }) as Arc<dyn ToolApprovalBroker>)
                    })
            },
            command_policy: Some(self.config.security.command_policy.clone()),
            orchestrator,
            consult_broker,
            router_probe: router_probe_broker,
            benchmark_broker,
            benchmark_control: benchmark_control_broker,
            wave_channel: bindings.and_then(|bindings| bindings.wave_channel.clone()),
            approval_policy_override,
            sandbox_mode_override,
            additional_workspaces,
            context_window,
            context_pressure,
            plan_mode: tool_plan_mode,
            process_jobs: Some(process_jobs),
        };

        let summary = crate::activity::summarize(&tool_name, &tool_call.arguments);
        // Serialize the arguments BEFORE `tool.execute` consumes them — this
        // is the evidence the live timeline (and the durable event row) shows
        // for "what actually ran", bounded like every other activity field.
        let arguments_json = shared::activity::activity_evidence_preview(
            &tool_call.arguments.to_string(),
            shared::activity::ACTIVITY_EVIDENCE_MAX_CHARS,
        );
        emitter.emit(AgentActivity::ToolStarted {
            tool_call_id: tool_call_id.clone(),
            tool_name: tool_name.clone(),
            summary: summary.clone(),
            arguments_json: Some(arguments_json.clone()),
        });
        let started = std::time::Instant::now();

        let result: Result<ToolResult> = {
            // Pin the pre-mutation state
            // into the shadow checkpoint repo before every mutating
            // tool call, so `/undo` — revert the last
            // AI edit — or the operator checkpoint surface always has
            // the last edit's predecessor to rewind to. The
            // checkpoint tools are excluded (they manage the repo
            // themselves) and `project_memory` writes only `.oxagent/`,
            // which the shadow repo excludes — a snapshot before
            // either would be a clean no-op. Best-effort: a snapshot
            // failure is logged, never a tool failure.
            if self.config.agent.loop_config.checkpoint_tools
                && self.tools.is_mutation(&tool_name)
                && !matches!(
                    tool_name.as_str(),
                    "workspace_snapshot" | "workspace_restore" | "project_memory"
                )
            {
                if let Err(error) = crate::checkpoint_tools::auto_snapshot_before_mutation(
                    &ctx.workspace,
                    &tool_name,
                    self.config.agent.loop_config.checkpoint_retention,
                )
                .await
                {
                    warn!(
                        ?error,
                        tool = %tool_name,
                        "Auto-checkpoint before mutation failed; continuing without it"
                    );
                }
            }
            // dsh tool-call-timeout-policy parity: a tool that declares a
            // limit is cut off at it with a clean, model-visible error; a
            // tool without a declaration dispatches untouched. Arming the
            // deadline inside the raced future keeps the bias below intact —
            // an operator Stop still wins over a declared limit. The turn
            // deadline does not participate: `TurnDeadline` arms only inside
            // the provider fetch and is dropped before tools run, so the
            // declared limit — not the fetch watchdog — is the dispatch's
            // cooperative bound.
            let tool_limit_ms = tool.timeout_ms();
            let deadline_bounded = async {
                match tool_limit_ms {
                    Some(ms) => {
                        let limit = std::time::Duration::from_millis(ms);
                        match tokio::time::timeout(
                            limit,
                            tool.execute(ctx, Self::coerce_string_arguments(tool_call.arguments)),
                        )
                        .await
                        {
                            Ok(result) => Ok(result?),
                            // Elapsed: hand the model dsh
                            // tool-call-timeout-policy's exact wording — the
                            // generic Err path would stamp its category onto
                            // it. `error` stays set so telemetry and the
                            // persisted view read as a failed call.
                            Err(_) => {
                                warn!(
                                    tool = %tool_name,
                                    limit_ms = ms,
                                    "Tool dispatch hit its declared limit"
                                );
                                Ok(ToolResult {
                                    tool_name: tool_name.clone(),
                                    output: format!("Error: tool call timed out after {ms}ms"),
                                    error: Some(format!("tool call timed out after {ms}ms")),
                                    data: None,
                                })
                            }
                        }
                    }
                    None => {
                        tool.execute(ctx, Self::coerce_string_arguments(tool_call.arguments))
                            .await
                    }
                }
            };
            match Self::await_tool_call(run_cancellation.as_ref(), deadline_bounded).await {
                // The tool future was abandoned on a cancel: report the cancel
                // as an error so the runner finalizes the run as cancelled.
                // Wrapping it as a tool result (below) would hand the model a
                // "Error: …" to retry inside a run the operator already killed.
                None => Err(shared::error::Error::Agent(format!(
                    "Run cancelled during the {tool_name} tool call — the tool was \
                     abandoned, not waited out"
                ))),
                Some(Ok(result)) => Ok(result),
                Some(Err(e)) => {
                    error!(error = %e, tool = %tool_name, "Tool execution failed");
                    Ok(ToolResult {
                        tool_name: tool_name.clone(),
                        output: format!("Error: {}", e),
                        error: Some(e.to_string()),
                        data: None,
                    })
                }
            }
        };

        let elapsed = started.elapsed().as_millis() as u64;
        let result = result?;
        let output_preview = shared::activity::activity_evidence_preview(
            &result.output,
            shared::activity::ACTIVITY_EVIDENCE_MAX_CHARS,
        );
        emitter.emit(AgentActivity::ToolCompleted {
            tool_call_id: tool_call_id.clone(),
            tool_name: tool_name.clone(),
            summary,
            success: result.error.is_none(),
            duration_ms: elapsed,
            arguments_json: Some(arguments_json),
            error: result.error.clone(),
            output_preview: Some(output_preview),
            exit_code: shared::activity::activity_exit_code(&result),
        });

        Ok(result)
    }

    pub(crate) async fn mutation_verifier_footer(&self, session_id: &SessionId) -> Option<String> {
        let workspace = self.session_workspace(session_id).await;
        // `git diff` is a blocking subprocess (fork/exec/wait); run it on the
        // blocking pool so it doesn't stall the Tokio worker thread. Mirrors
        // the `process.exec` tool's `spawn_blocking` pattern.
        let stat = tokio::task::spawn_blocking(move || {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(&workspace)
                .arg("diff")
                .arg("--stat")
                .output()
                .ok()?;
            if !output.status.success() {
                return None;
            }
            let stat = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if stat.is_empty() {
                return None;
            }
            Some(stat.lines().take(20).collect::<Vec<_>>().join("\n"))
        })
        .await
        .ok()
        .flatten()?;
        Some(include_str!("../../../../prompts/mutation-verifier.md").replace("{stat}", &stat))
    }

    pub(crate) async fn persist_agent_run_audit(
        &self,
        trajectory: &TrajectoryRecord,
        mode: AuditPersistMode,
    ) {
        let mut run = trajectory.to_agent_run_record();
        // The ablation substrate: link this run to its effective loop config
        // (content-hashed, deduped). A failed snapshot write never blocks the
        // audit itself — the run row lands with a NULL link instead.
        match self.stamp_harness_snapshot(&trajectory.session_id).await {
            Ok(snapshot_id) => run.harness_snapshot_id = Some(snapshot_id),
            Err(error) => warn!(error = %error, "Failed to stamp harness snapshot"),
        }

        // The run's own answer row. The loop appended the final prose — and
        // any held turn's before it — ahead of this terminal write, so the
        // newest assistant row in the session is THIS run's answer: one live
        // turn per session, so a neighbouring run's row cannot be newest here.
        // A run that produced no answer text (cancelled, errored, tool-only)
        // stamps nothing rather than pointing at whatever row was already
        // there, which would hang the run's cost line on a previous turn.
        if run.final_response.is_some() {
            match self
                .memory
                .latest_assistant_message_id(&trajectory.session_id)
                .await
            {
                Ok(message_id) => run.final_message_id = message_id,
                Err(error) => warn!(error = %error, "Failed to stamp the run's answer row"),
            }
        }

        // The live `RunState` (still in `active_runs` at this point) holds the
        // authoritative events and command approvals for this run. Events reach
        // the database only at approval transitions (`record_agent_run_event`,
        // which the UI watches), so the record's `events` are the in-memory
        // trajectory's — read from here rather than re-read from the DB, which
        // would echo back only the approval rows. Steps, the run row, and the
        // receipt all land in this one terminal transaction.
        if let Some((events, command_approvals)) = self
            .active_run_audit_fragments(&trajectory.session_id)
            .await
        {
            run.events = events;
            run.command_approvals = command_approvals;
        }

        let memory = self.memory.as_ref();
        let checkpoint = matches!(mode, AuditPersistMode::Checkpoint);
        // The receipt's derivation borrows the record, so it completes before
        // the record moves into its persist — no whole-trajectory deep clone
        // to keep it alive.
        let mut receipt = memory::FlightReceipt::from_agent_run(&run);
        Self::stamp_receipt_call_windows(&mut receipt.tool_calls, &trajectory.steps);
        // P3 eval hook `subagent_used`: stamp the receipt when this run's
        // trajectory actually delegated (a successful `grug_agent` subagent
        // call or a `swarm_spawn` wave). OxMark's delegation scoring reads
        // the signal structurally, off the receipt, the way
        // `min_parallel_width` reads the wave shape.
        let subagent_used = super::subagent_used_in_steps(&trajectory.steps);
        if subagent_used {
            if let Some(object) = receipt.metadata.as_object_mut() {
                object.insert("subagent_used".to_string(), serde_json::Value::Bool(true));
            }
        }
        // Ordinary-run verification accounting (e2e audit F-E2E-4a): the
        // benchmark runner was the only FlightVerification producer, so a
        // normal session that ran its suites via process_exec still showed
        // `verification_count: 0`. Project the run's test-shaped exec calls
        // onto the receipt with the same predicate the nudge family uses.
        let derived_verifications = super::receipt_verifications_from_steps(
            &receipt.receipt_id,
            receipt.verifications.len(),
            &run.steps,
        );
        if !derived_verifications.is_empty() {
            receipt.verifications.extend(derived_verifications);
            receipt.verification_count = receipt.verifications.len();
            receipt.verification_failed_count = receipt
                .verifications
                .iter()
                .filter(|item| !item.success)
                .count();
        }
        if checkpoint {
            if let Err(err) = memory.checkpoint_agent_audit(run, receipt).await {
                warn!(error = %err, "Failed to persist agent run audit checkpoint");
            }
        } else {
            // A chat-path wave's `swarm_runs` row shares this run's id and no
            // other site transitions it, so a terminal parent must settle it —
            // otherwise the run view keeps reading RUNNING over a wave that is
            // over. The statement itself is gated on `origin = 'delegated'` and
            // never writes `result_json`, so a launched swarm (whose
            // `finalize_swarm_run` owns the rollup) cannot be disturbed.
            let wave_run_id = run.run_id.clone();
            let wave_status = wave_status_for_run(&run.status);
            let wave_error = run.error.clone();
            if let Err(err) = memory.record_agent_run(run).await {
                warn!(error = %err, "Failed to persist agent run audit record");
            }
            if let Some(status) = wave_status {
                settle_wave_row_if_finished(memory, &wave_run_id, status, wave_error.as_deref())
                    .await;
            }
            if let Err(err) = memory.upsert_flight_receipt(receipt).await {
                warn!(error = %err, "Failed to persist agent flight receipt");
            }
        }
        // Retention (`receipt_retention`, default 100): every run finalizes a
        // receipt, so bound the per-session history right after the write —
        // the just-persisted receipt is the newest and always kept. Children
        // cascade; benchmark task-run rows survive via ON DELETE SET NULL.
        // Best-effort, same contract as the upsert above.
        if let Err(err) = memory
            .prune_flight_receipts(
                &trajectory.session_id,
                self.config.agent.loop_config.receipt_retention,
            )
            .await
        {
            warn!(error = %err, "Failed to prune flight receipts");
        }
    }
}

#[cfg(test)]
mod tests {
    //! The tool-call race. A run whose tool hung ignored Stop completely: the
    //! token fired, the supervisor reported the run cancelled, and the turn sat
    //! inside the tool until the process was restarted — after which every
    //! message in that thread queued behind a run that was never going to end.

    use super::*;

    fn done(output: &str) -> Result<ToolResult> {
        Ok(ToolResult {
            tool_name: "stub".to_string(),
            output: output.to_string(),
            error: None,
            data: None,
        })
    }

    #[tokio::test]
    async fn a_cancel_abandons_a_tool_call_that_never_returns() {
        let token = tokio_util::sync::CancellationToken::new();
        let canceller = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            canceller.cancel();
        });
        let settled = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            Agent::await_tool_call(Some(&token), std::future::pending::<Result<ToolResult>>()),
        )
        .await
        .expect("a cancelled tool call must settle, not hang");
        assert!(
            settled.is_none(),
            "a cancelled tool call reports abandoned so the run finalizes cancelled"
        );
    }

    #[tokio::test]
    async fn an_already_cancelled_run_never_runs_the_tool() {
        let token = tokio_util::sync::CancellationToken::new();
        token.cancel();
        assert!(
            Agent::await_tool_call(Some(&token), async { done("late") })
                .await
                .is_none(),
            "a cancel that already landed must win over a tool about to run"
        );
    }

    #[tokio::test]
    async fn a_tool_that_returns_settles_its_result_untouched() {
        let with_token = tokio_util::sync::CancellationToken::new();
        let settled = Agent::await_tool_call(Some(&with_token), async { done("ok") })
            .await
            .expect("an uncancelled run keeps the tool's result");
        assert_eq!(settled.unwrap().output, "ok");
        // No run binding (CLI, benchmark cells) has nothing to race.
        let unbound = Agent::await_tool_call(None, async { done("cli") })
            .await
            .expect("an unbound tool call always returns");
        assert_eq!(unbound.unwrap().output, "cli");
    }
}

/// Settle the `delegated` `swarm_runs` row that shares this run's id — once
/// every child of the wave is terminal. The statement is gated on
/// `origin = 'delegated'` (so a launch row, whose `finalize_swarm_run` owns the
/// rollup, is never touched) and never writes `result_json`. The child gate
/// keeps a background wave's row `running` while its children still work.
async fn settle_wave_row_if_finished(
    memory: &memory::Store,
    run_id: &str,
    status: &str,
    error: Option<&str>,
) {
    let Ok(children) = memory.list_swarm_children(run_id).await else {
        return;
    };
    if children.iter().any(|child| {
        !matches!(
            child.status.as_str(),
            "completed" | "failed" | "cancelled" | "canceled" | "max_iterations"
        )
    }) {
        return;
    }
    let finished_at = chrono::Utc::now();
    if let Err(err) = memory
        .settle_delegated_swarm_run(run_id, status, &finished_at, error)
        .await
    {
        warn!(error = %err, run_id = %run_id, "Failed to settle the delegated wave row");
    }
}

/// Map a terminal agent-run status onto `swarm_runs.status`'s CHECK vocabulary
/// (`queued | running | completed | failed | cancelled | interrupted`), or
/// `None` for a status the wave table cannot express. The run row keeps its
/// richer status; the wave row only has to stop reading RUNNING.
fn wave_status_for_run(status: &str) -> Option<&'static str> {
    match status {
        "completed" | "succeeded" => Some("completed"),
        "canceled" | "cancelled" => Some("cancelled"),
        "interrupted" => Some("interrupted"),
        "failed" | "llm_error" | "tool_error" | "max_iterations" | "blocked" => Some("failed"),
        _ => None,
    }
}

#[cfg(test)]
mod wave_status_tests {
    use super::wave_status_for_run;

    #[test]
    fn terminal_run_statuses_map_into_the_wave_vocabulary() {
        assert_eq!(wave_status_for_run("completed"), Some("completed"));
        assert_eq!(wave_status_for_run("succeeded"), Some("completed"));
        assert_eq!(wave_status_for_run("max_iterations"), Some("failed"));
        assert_eq!(wave_status_for_run("llm_error"), Some("failed"));
        assert_eq!(wave_status_for_run("cancelled"), Some("cancelled"));
        assert_eq!(wave_status_for_run("interrupted"), Some("interrupted"));
        // A non-terminal status never settles the wave row.
        assert_eq!(wave_status_for_run("running"), None);
        assert_eq!(wave_status_for_run("queued"), None);
    }
}
