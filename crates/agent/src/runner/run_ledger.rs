//! OxLoop run-ledger facade: create/update/finish/clear the active
//! run entry and push its observable event trail.

use super::*;

/// The harness-note line for one OxLoop event, when that event is the loop
/// holding its own turn: `(label, detail)`.
///
/// The hold family is the set of frames whose whole job is to put a
/// corrective directive in front of the model mid-run. Those are exactly the
/// frames that must not read as conversation — the desktop renders the
/// resulting system note as the divider box between turns. Label-only: the
/// directive itself rides the run's message list for that run only, so
/// re-reading a nudge's full imperative out of history on every later turn
/// would nag instead of record.
fn hold_note(event: &OxLoopEvent) -> Option<(String, Option<String>)> {
    let name = event.name.as_str();
    let is_hold = name.ends_with(".nudge") || name == "oxloop.context.exhausted";
    if !is_hold {
        return None;
    }
    let gate = name
        .strip_prefix("oxloop.")
        .unwrap_or(name)
        .trim_end_matches(".nudge")
        .replace(['.', '_'], " ");
    let label = format!("Loop hold: {gate}");
    let message = event.message.trim();
    let detail = match (event.iteration, message.is_empty()) {
        (Some(iteration), false) => Some(format!("iteration {iteration} — {message}")),
        (_, false) => Some(message.to_string()),
        _ => None,
    };
    Some((label, detail))
}

/// The `(requested, serving)` pair when a dispatch walked past the picked agent
/// onto a fallback, else `None`. `requested == selected` is the common,
/// non-failover case; an absent or empty `requested_agent` is an Auto or
/// unpinned send, which is not a failover to announce.
fn failover_pair(route: &AgentRouteContext) -> Option<(&str, &str)> {
    let requested = route
        .requested_agent
        .as_deref()
        .filter(|name| !name.is_empty())?;
    let selected = route.selected_agent.as_str();
    (requested != selected).then_some((requested, selected))
}

impl Agent {
    pub(crate) async fn start_oxloop_run(
        &self,
        trajectory: &TrajectoryRecord,
        usage: &ContextUsageReport,
    ) {
        // The run-start frame prices the budget through the session's resolved
        // level, so a session override moves the meter's first frame too.
        // Resolved here rather than threaded in: this call site sits above the
        // loop's own override resolution, and one metadata read at run start
        // is cheaper than a parameter every caller must carry.
        let compression_threshold = self
            .session_overrides(&trajectory.session_id)
            .await
            .compression_threshold;
        self.active_runs.write().await.insert(
            trajectory.session_id.clone(),
            RunState {
                run_id: trajectory.run_id.clone(),
                runtime: OXLOOP_RUNTIME.to_string(),
                session_id: trajectory.session_id.clone(),
                channel: trajectory.channel.clone(),
                user_id: trajectory.user_id.clone(),
                model: trajectory.model.clone(),
                status: RunStatus::Running,
                current_iteration: None,
                holds: HoldState::default(),
                compacted: false,
                telemetry: OxLoopTelemetry::from_usage(&self.config, usage, compression_threshold),
                started_at: trajectory.started_at,
                finished_at: None,
                events: Vec::new(),
                steps: Vec::new(),
                command_approvals: Vec::new(),
            },
        );
        self.persist_agent_run_audit(trajectory, AuditPersistMode::Checkpoint)
            .await;
        self.push_oxloop_event(
            &trajectory.session_id,
            OxLoopEvent::new("oxloop.started", None, "OxLoop run started"),
        )
        .await;

        // A dispatch that walked past the picked agent onto a fallback is a
        // *failover*: the run's label (the operator's pin) and the model
        // actually serving the turn diverge. Announce it on the run's event
        // stream so the client's model picker can name the serving agent and
        // mark the switch — otherwise the picker keeps showing a pin that is
        // not the brain answering.
        if let Some((requested, selected)) =
            trajectory.route_context.as_ref().and_then(failover_pair)
        {
            self.push_oxloop_event(
                &trajectory.session_id,
                OxLoopEvent::new(
                    "oxloop.agent.failover",
                    None,
                    format!(
                        "Failover: '{requested}' did not serve this turn — running on '{selected}'"
                    ),
                )
                .with_payload(serde_json::json!({
                    "requested_agent": requested,
                    "selected_agent": selected,
                    "model": trajectory.model,
                })),
            )
            .await;
        }
    }

    pub(crate) async fn update_oxloop_run(
        &self,
        session_id: &SessionId,
        update: impl FnOnce(&mut RunState),
    ) {
        if let Some(run) = self.active_runs.write().await.get_mut(session_id) {
            update(run);
        }
    }

    /// Whether a compaction landed during the run `session_id` currently has
    /// active. The live `ContextPressure` activity frames read it (see
    /// [`RunState::compacted`]). `false` when no run is active — a pre-run
    /// context build's compaction reaches the flag via `PreparedPrompt`.
    pub(crate) async fn run_compacted(&self, session_id: &SessionId) -> bool {
        self.active_runs
            .read()
            .await
            .get(session_id)
            .map(|run| run.compacted)
            .unwrap_or(false)
    }

    pub(crate) async fn finish_oxloop_run(&self, session_id: &SessionId, status: RunStatus) {
        self.update_oxloop_run(session_id, |run| {
            run.status = status.clone();
            run.current_iteration = None;
            run.finished_at = Some(Utc::now());
        })
        .await;
        // Record the session's terminal status where the desktop can read it
        // without a per-session runs query: the sessions list already loads
        // this metadata, so a swarm child's quiet row (Done / Failed / Stopped)
        // survives a reload and a reconnect and cannot disagree with the run
        // record — this IS the run's terminal settle.
        if let Err(error) = self
            .memory
            .update_session_metadata(session_id, |meta| {
                shared::types::apply_last_run_status(meta, Some(status.as_str()));
            })
            .await
        {
            tracing::warn!(
                session = %session_id,
                %error,
                "failed to record the session's last run status"
            );
        }
        // The payload carries the status structurally so the memory layer's
        // lost-finalization recovery can read it without parsing prose (the
        // message stays the human line; recovery falls back to it for events
        // recorded before the payload existed).
        self.push_oxloop_event(
            session_id,
            OxLoopEvent::new(
                "oxloop.finished",
                None,
                format!("OxLoop run finished with status {}", status.as_str()),
            )
            .with_payload(serde_json::json!({ "status": status.as_str() })),
        )
        .await;
    }

    pub(crate) async fn clear_oxloop_run(&self, session_id: &SessionId) {
        self.active_runs.write().await.remove(session_id);
    }

    /// Terminal bookkeeping for a run the loop must fail with an `LlmError`:
    /// record the status on the trajectory and the durable run, tell the UI,
    /// and clear the transient run state. Returns the error so the caller can
    /// propagate it. The provider-error terminal path in
    /// `run_reasoning_loop` stays inline — its failure triage interleaves
    /// with this bookkeeping and must run before the active run clears.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn fail_run_with_llm_error(
        &self,
        session_id: &SessionId,
        emitter: &crate::activity::ActivityEmitter,
        trajectory: &mut TrajectoryRecord,
        iteration: usize,
        event_name: &str,
        event_message: &str,
        reasoning: Option<String>,
        error: Error,
    ) -> Error {
        trajectory.status = RunStatus::LlmError.as_str().to_string();
        trajectory.error = Some(error.to_string());
        trajectory.finished_at = Some(Utc::now());
        self.push_oxloop_event(
            session_id,
            OxLoopEvent::new(event_name, Some(iteration), event_message),
        )
        .await;
        emitter.emit(AgentActivity::RunCompleted {
            status: RunStatus::LlmError.as_str().to_string(),
            content: String::new(),
            reasoning,
            error: Some(error.to_string()),
        });
        self.finish_oxloop_run(session_id, RunStatus::LlmError)
            .await;
        self.persist_agent_run_audit(trajectory, AuditPersistMode::Terminal)
            .await;
        self.cancellations.write().await.remove(session_id);
        self.clear_oxloop_run(session_id).await;
        error
    }

    /// Decide what happens to a turn whose leaked tool-call markup yielded no
    /// executable tool call. A markup-stripped remainder
    /// that reads as a real answer is honored as a normal final response; a
    /// fragment-only remainder is held once with a syntax nudge, and a second
    /// markup-only turn fails the run with an `LlmError` instead of completing
    /// silently — the silent zero-work complete is exactly the "thread just
    /// stopped" report this recovery exists for.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn handle_leaked_markup_without_calls(
        &self,
        session_id: &SessionId,
        llm_messages: &mut Vec<ChatMessage>,
        reasoning_content: Option<String>,
        reasoning_ms: Option<u64>,
        prose: String,
        iteration: usize,
        nudge_fired: &mut bool,
        emitter: &crate::activity::ActivityEmitter,
        trajectory: &mut TrajectoryRecord,
    ) -> Result<LeakedMarkupDisposition> {
        if is_substantive_prose(&prose) {
            return Ok(LeakedMarkupDisposition::SubstantiveProse);
        }
        if *nudge_fired {
            let error = Error::Llm(
                "Provider returned tool-call markup in the response text twice; after a \
                 recovery nudge the response still carried no executable tool call"
                    .to_string(),
            );
            let error = self
                .fail_run_with_llm_error(
                    session_id,
                    emitter,
                    trajectory,
                    iteration,
                    "oxloop.tool_markup.failed",
                    "Leaked tool-call markup again after a recovery nudge — failing the \
                     run instead of completing silently",
                    None,
                    error,
                )
                .await;
            return Err(error);
        }
        *nudge_fired = true;
        self.append_held_assistant_turn(
            session_id,
            llm_messages,
            prose,
            reasoning_content,
            reasoning_ms,
        )
        .await;
        llm_messages.push(ChatMessage::text(
            "system",
            crate::prompts::TOOL_MARKUP_NUDGE.to_string(),
        ));
        self.push_oxloop_event(
            session_id,
            OxLoopEvent::new(
                "oxloop.tool_markup.nudge",
                Some(iteration),
                "Holding completion: response carried tool-call markup but no \
                 executable tool call",
            ),
        )
        .await;
        Ok(LeakedMarkupDisposition::Held)
    }

    /// Arm the drop guard that keeps a dead run from bricking its session.
    ///
    /// `run_reasoning_loop` inserts the session's `active_runs` entry (the
    /// single-active-run guard every send checks) and its `cancellations`
    /// flag, then cleans both up at its terminal sites. But any path that
    /// leaves the function without reaching one — an early `?` propagation,
    /// or the driving future being dropped at an await point (a disconnected
    /// REST caller aborts the inline handler, a task abort mid-run) — leaked
    /// the entries: every later send 409'd "a run is already active" with no
    /// Observable run to stop, until an explicit `oxloop/cancel` (
    /// F18). The guard removes both entries when it drops armed, keyed to the
    /// exact run id so it can never clear a newer run's registration.
    /// Idempotent: the terminal paths already cleared the maps, so a defused
    /// (or post-cleanup) drop is a no-op.
    pub(crate) fn arm_active_run_guard(
        &self,
        session_id: &SessionId,
        run_id: &str,
    ) -> ActiveRunGuard {
        ActiveRunGuard {
            active_runs: Arc::clone(&self.active_runs),
            cancellations: Arc::clone(&self.cancellations),
            session_id: session_id.clone(),
            run_id: run_id.to_string(),
            armed: true,
            memory: Some(Arc::clone(&self.memory)),
        }
    }

    pub(crate) async fn push_oxloop_event(&self, session_id: &SessionId, event: OxLoopEvent) {
        let snapshot = {
            let mut active_runs = self.active_runs.write().await;
            active_runs.get_mut(session_id).map(|run| {
                run.events.push(event.clone());
                RunSnapshot::from_run(run)
            })
        };
        let Some(snapshot) = snapshot else {
            return;
        };
        // A hold is something the loop said to the model, not something the
        // operator or the assistant said to them. Recording it here — the one
        // seam every hold passes through — is what makes it the transcript's
        // third voice: the desktop renders the system note as the middle box
        // between turns, so a nudge never reads as chat the operator has to
        // interpret as their own or the assistant's words.
        if let Some((label, detail)) = hold_note(&event) {
            self.persist_harness_note(session_id, &label, detail.as_deref())
                .await;
        }
        let rowid = match self
            .memory
            .record_agent_run_event(event_to_record(
                &snapshot.run_id,
                &snapshot.session_id,
                &event,
            ))
            .await
        {
            Ok(rowid) => Some(rowid),
            Err(error) => {
                warn!(error = %error, "Failed to persist OxLoop event");
                // Live-only frame: without a persisted row there is no replay
                // cursor, and a stale one would duplicate events on resync.
                None
            }
        };
        if let Some(sink) = self.oxloop_event_sink.read().await.clone() {
            sink(snapshot, event, rowid);
        }
    }
}

/// Drop guard over one run's `active_runs` + `cancellations` registrations —
impl Agent {
    /// This session worker's background-job registry, created on first use.
    /// One per session: a job outlives its *run* (fire the build, end the
    /// turn, check the next message) but never its worker.
    pub(crate) async fn session_process_jobs(
        &self,
        session_id: &SessionId,
    ) -> Arc<tools::ProcessJobRegistry> {
        let mut jobs = self.process_jobs.write().await;
        jobs.entry(session_id.clone())
            .or_insert_with(|| Arc::new(tools::ProcessJobRegistry::new()))
            .clone()
    }

    /// Group-kill every live background job this agent knows about, after a
    /// bounded grace for near-done jobs. The shutdown-drain hook: called
    /// from `Runtime::shutdown` inside the existing run-drain window so the
    /// desktop shell's 8 s SIGKILL ceiling is never in play. Returns the
    /// reaped job count.
    pub(crate) async fn drain_all_process_jobs(&self, grace: std::time::Duration) -> usize {
        let registries: Vec<Arc<tools::ProcessJobRegistry>> = {
            let jobs = self.process_jobs.read().await;
            jobs.values().cloned().collect()
        };
        // One grace covers every registry — near-done jobs (a build about to
        // land) get the window, then the group kills land together.
        if !registries.is_empty() && !grace.is_zero() {
            tokio::time::sleep(grace).await;
        }
        registries
            .iter()
            .map(|registry| registry.terminate_all(std::time::Duration::ZERO))
            .sum()
    }

    /// Drop a session's registry — the session lifecycle reset (delete, id
    /// reuse). The registry's `Drop` group-kills anything still running, so
    /// a worker reset can never leak children.
    pub(crate) async fn take_process_jobs(
        &self,
        session_id: &SessionId,
    ) -> Option<Arc<tools::ProcessJobRegistry>> {
        self.process_jobs.write().await.remove(session_id)
    }

    /// Drain the session's background-job completion notices and render one
    /// bounded note per terminal job (plus its `oxloop.process.job.*`
    /// event). Empty when every terminal state was already delivered inline
    /// by a `wait`/`kill`, or nothing finished. The session spool is pruned
    /// to `spool_retention` on the same pass — background jobs write spool
    /// files that nothing else bounds.
    pub(crate) async fn drain_process_job_notices(
        &self,
        session_id: &SessionId,
        iteration: Option<usize>,
    ) -> Vec<String> {
        let registry = {
            let jobs = self.process_jobs.read().await;
            jobs.get(session_id).cloned()
        };
        let Some(registry) = registry else {
            return Vec::new();
        };
        let notices = registry.drain_notices();
        if notices.is_empty() {
            return Vec::new();
        }
        let mut lines = Vec::with_capacity(notices.len());
        for notice in notices {
            let event_name = if notice.reaped {
                "oxloop.process.job.reaped"
            } else {
                match notice.status.state {
                    tools::ProcessJobState::Exited { .. }
                    | tools::ProcessJobState::Failed { .. } => "oxloop.process.job.completed",
                    tools::ProcessJobState::Killed => "oxloop.process.job.killed",
                    tools::ProcessJobState::Timeout => "oxloop.process.job.timeout",
                    tools::ProcessJobState::Running => "oxloop.process.job.completed",
                }
            };
            self.push_oxloop_event(
                session_id,
                OxLoopEvent::new(event_name, iteration, notice.status.render_line()).with_payload(
                    serde_json::json!({
                        "job_id": notice.job_id,
                        "state": notice.status.state.label(),
                        "spool_path": notice.status.spool_path,
                    }),
                ),
            )
            .await;
            lines.push(format!(
                "{} Output: {} (read it any time).",
                notice.status.render_line(),
                notice.status.spool_path
            ));
        }
        let workspace = self.session_workspace(session_id).await;
        super::support::prune_spool_dir(
            &shared::workspace_state::spool_dir(&workspace).join(session_id),
            self.config.agent.loop_config.spool_retention,
        );
        lines
    }
}

/// see [`Agent::arm_active_run_guard`] for the contract.
pub(crate) struct ActiveRunGuard {
    active_runs: Arc<RwLock<HashMap<SessionId, RunState>>>,
    cancellations: Arc<RwLock<HashMap<SessionId, Arc<AtomicBool>>>>,
    session_id: SessionId,
    run_id: String,
    armed: bool,
    /// Durable store for the dropped-future terminal persist. `None` only in
    /// map-only tests; a production guard always carries it.
    memory: Option<Arc<memory::Store>>,
}

impl ActiveRunGuard {
    /// Disarm before a normal return: the terminal paths cleaned the maps
    /// themselves, and the guard must not fire on the way out.
    pub(crate) fn defuse(mut self) {
        self.armed = false;
    }
}

impl Drop for ActiveRunGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        remove_registrations_owned(
            &self.active_runs,
            &self.cancellations,
            &self.session_id,
            &self.run_id,
        );
        // The maps are only the session's liveness; the durable record still
        // says `running`, and no terminal site will ever run for this future —
        // it is already dropped. Persist the interrupted truth NOW instead of
        // parking the row in the zombie sweep's 45-minute staleness window
        // with its flight receipt `running` forever. Best-effort: a
        // runtime-less drop (shutdown
        // teardown) has no task to spawn, and `finalize_at_shutdown` owns
        // those rows.
        let Some(memory) = self.memory.take() else {
            return;
        };
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let session_id = self.session_id.clone();
        let run_id = self.run_id.clone();
        drop(tokio::spawn(async move {
            let reason =
                "Run interrupted: the driving future was dropped before finalizing (await-point drop)";
            let event = memory::AgentRunEventRecord {
                event_id: uuid::Uuid::new_v4().to_string(),
                run_id: run_id.clone(),
                session_id: memory::SessionId::from(session_id.clone()),
                name: "oxloop.finished".to_string(),
                iteration: None,
                message: "OxLoop run finished with status interrupted".to_string(),
                payload: serde_json::json!({ "status": "interrupted" }),
                created_at: Utc::now(),
            };
            // One transaction: an observer that finds the `interrupted` row also
            // finds the terminal event, so the timeline can never end without
            // one. `0` means the row was already terminal — nothing is written,
            // and no event is fabricated for someone else's run.
            let finalized = memory
                .finalize_stale_agent_run_with_event(&run_id, reason, event)
                .await
                .unwrap_or(0);
            if finalized == 0 {
                return;
            }
            // The session's own settled status. `finish_oxloop_run` is the only
            // other writer, and a dropped future never reaches it — so without
            // this the session's sidebar row and its thread read live on a dead
            // run until something else happened to overwrite the field.
            if let Err(error) = memory
                .update_session_metadata(&session_id, |meta| {
                    shared::types::apply_last_run_status(meta, Some("interrupted"));
                })
                .await
            {
                warn!(
                    %session_id,
                    %error,
                    "Failed to stamp the dropped run's session status"
                );
            }
            // A chat-path wave's `swarm_runs` row shares this run's id and no
            // other site transitions it, so a dropped parent left the run view
            // reading RUNNING over a wave that was already dead. Targeted
            // UPDATE keyed by run id: a no-op for a plain chat run, and the
            // `finalized > 0` gate above is what keeps it from overwriting a
            // wave that had already settled.
            if let Err(error) = memory
                .update_swarm_run_status(
                    &run_id,
                    "interrupted",
                    Some(&Utc::now()),
                    None,
                    Some(
                        "Parent run was dropped before the wave settled \
                         (await-point drop)",
                    ),
                )
                .await
            {
                warn!(%run_id, %error, "Failed to settle the dropped run's wave row");
            }
            match memory.finalize_orphaned_flight_receipts().await {
                Ok(healed) if healed > 0 => {
                    warn!(
                        %run_id,
                        healed,
                        "Finalized flight receipts orphaned by the dropped run"
                    );
                }
                Ok(_) => {}
                Err(error) => {
                    warn!(%run_id, %error, "Failed to heal the dropped run's flight receipt");
                }
            }
        }));
    }
}

fn remove_registrations_owned(
    active_runs: &Arc<RwLock<HashMap<SessionId, RunState>>>,
    cancellations: &Arc<RwLock<HashMap<SessionId, Arc<AtomicBool>>>>,
    session_id: &SessionId,
    run_id: &str,
) {
    let mut runs = match active_runs.try_write() {
        Ok(runs) => runs,
        Err(_) => {
            let active_runs = Arc::clone(active_runs);
            let cancellations = Arc::clone(cancellations);
            let session_id = session_id.clone();
            let run_id = run_id.to_string();
            // Dropping the join handle detaches the task; the removal is
            // fire-and-forget by design.
            drop(tokio::spawn(async move {
                remove_registrations_async(&active_runs, &cancellations, &session_id, &run_id)
                    .await;
            }));
            return;
        }
    };
    let stale = matches!(runs.get(session_id), Some(run) if run.run_id == run_id);
    if stale {
        runs.remove(session_id);
        if let Ok(mut flags) = cancellations.try_write() {
            flags.remove(session_id);
        }
    }
}

async fn remove_registrations_async(
    active_runs: &RwLock<HashMap<SessionId, RunState>>,
    cancellations: &RwLock<HashMap<SessionId, Arc<AtomicBool>>>,
    session_id: &SessionId,
    run_id: &str,
) {
    let mut runs = active_runs.write().await;
    let stale = matches!(runs.get(session_id), Some(run) if run.run_id == run_id);
    if stale {
        runs.remove(session_id);
        if let Ok(mut flags) = cancellations.try_write() {
            flags.remove(session_id);
        }
    }
}

#[cfg(test)]
mod active_run_guard_tests {
    use super::*;

    fn run_state(session: &str, run: &str) -> RunState {
        RunState {
            run_id: run.to_string(),
            runtime: OXLOOP_RUNTIME.to_string(),
            session_id: session.to_string(),
            channel: "test".to_string(),
            user_id: None,
            model: "test-model".to_string(),
            status: RunStatus::Running,
            current_iteration: None,
            holds: HoldState::default(),
            compacted: false,
            telemetry: OxLoopTelemetry::from_usage(
                &config::Config::default(),
                &ContextUsageReport::default(),
                config::Config::default()
                    .agent
                    .loop_config
                    .compression_threshold,
            ),
            started_at: Utc::now(),
            finished_at: None,
            events: Vec::new(),
            steps: Vec::new(),
            command_approvals: Vec::new(),
        }
    }

    fn guard(
        active_runs: &Arc<RwLock<HashMap<SessionId, RunState>>>,
        cancellations: &Arc<RwLock<HashMap<SessionId, Arc<AtomicBool>>>>,
        session: &str,
        run: &str,
    ) -> ActiveRunGuard {
        ActiveRunGuard {
            active_runs: Arc::clone(active_runs),
            cancellations: Arc::clone(cancellations),
            session_id: session.to_string(),
            run_id: run.to_string(),
            armed: true,
            memory: None,
        }
    }

    /// A receipt stuck `running` for `run_id`, as the loop leaves it
    /// mid-flight before its terminal write.
    fn running_receipt(run: &str) -> memory::FlightReceipt {
        let now = Utc::now();
        memory::FlightReceipt {
            receipt_id: format!("oxloop:{run}"),
            kind: "oxloop".to_string(),
            run_id: run.to_string(),
            session_id: "s".to_string(),
            thread_id: "s".to_string(),
            route_mode: None,
            requested_agent: None,
            selected_agent: None,
            status: "running".to_string(),
            outcome_reason: None,
            channel: Some("test".to_string()),
            user_id: None,
            model: Some("test-model".to_string()),
            trigger: None,
            workspace_path: None,
            branch_name: None,
            base_revision: None,
            head_revision: None,
            started_at: Some(now),
            finished_at: None,
            duration_ms: None,
            total_tool_calls: 0,
            verification_count: 0,
            verification_failed_count: 0,
            approval_count: 0,
            approval_denied_count: 0,
            changed_file_count: 0,
            changes_diff: None,
            final_response: None,
            final_reasoning: None,
            error: None,
            summary: None,
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            metadata: serde_json::json!({}),
            created_at: now,
            updated_at: now,
            tool_calls: Vec::new(),
            command_approvals: Vec::new(),
            verifications: Vec::new(),
            files: Vec::new(),
            events: Vec::new(),
            skills: Vec::new(),
        }
    }

    /// The durable half of the drop path: an armed guard dropped mid-run must
    /// persist the interrupted row, its terminal event, and the orphaned
    /// flight receipt — not just clean the maps (otherwise a `running` row
    /// sits for the zombie sweep's 45-minute window and a `running` receipt
    /// sits forever).
    #[tokio::test]
    async fn dropped_guard_persists_the_durable_interrupted_truth() {
        let dir = tempfile::tempdir().unwrap();
        let memory = Arc::new(memory::Store::from(
            memory::Memory::load_persistent(dir.path().join("memory.db"))
                .await
                .unwrap(),
        ));
        let active_runs = Arc::new(RwLock::new(HashMap::new()));
        let cancellations = Arc::new(RwLock::new(HashMap::new()));
        active_runs
            .write()
            .await
            .insert("s".to_string(), run_state("s", "run-1"));

        memory
            .record_agent_run(memory::AgentRunRecord {
                final_message_id: None,
                harness_snapshot_id: None,
                thinking_style: None,
                reasoning_effort: None,
                run_id: "run-1".to_string(),
                session_id: "s".to_string(),
                channel: "test".to_string(),
                user_id: None,
                model: "test-model".to_string(),
                thread_id: "s".to_string(),
                route_mode: None,
                requested_agent: None,
                selected_agent: None,
                status: "running".to_string(),
                started_at: Utc::now(),
                finished_at: None,
                final_response: None,
                final_reasoning: None,
                error: None,
                total_tool_calls: 0,
                steps: Vec::new(),
                events: Vec::new(),
                command_approvals: Vec::new(),
                prompt_tokens: 0,
                completion_tokens: 0,
                total_tokens: 0,
                reported_reasoning_tokens: 0,
                reasoning_tokens_complete: false,
                estimated_reasoning_tokens: 0,
                usage_source: "unknown".to_string(),
                provider_attempts: None,
                provider_retry_count: None,
                provider_attempts_complete: false,
                cached_input_tokens: 0,
                cache_write_tokens: 0,
                cache_miss_tokens: 0,
                cache_breakdown_calls: 0,

                prompt_section_sizes: Vec::new(),
                tool_surface_bytes: None,
            })
            .await
            .unwrap();
        memory
            .upsert_swarm_run(
                "run-1",
                "s",
                "wave goal",
                "running",
                1,
                "workspace",
                &Utc::now(),
                None,
                None,
                None,
            )
            .await
            .unwrap();
        memory
            .upsert_flight_receipt(running_receipt("run-1"))
            .await
            .unwrap();

        let armed = ActiveRunGuard {
            active_runs: Arc::clone(&active_runs),
            cancellations: Arc::clone(&cancellations),
            session_id: "s".to_string(),
            run_id: "run-1".to_string(),
            armed: true,
            memory: Some(Arc::clone(&memory)),
        };
        drop(armed);

        let session = "s".to_string();
        // The spawned cleanup heals the receipt after settling the run, session,
        // and wave. Wait for that final write before inspecting the earlier ones.
        let receipt = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let receipts = memory
                    .list_flight_receipts(memory::FlightReceiptQuery {
                        limit: 50,
                        ..Default::default()
                    })
                    .await
                    .unwrap();
                if let Some(receipt) = receipts
                    .into_iter()
                    .find(|r| r.run_id == "run-1" && r.status == "failed")
                {
                    break receipt;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the orphaned receipt is healed");
        assert_eq!(receipt.outcome_reason.as_deref(), Some("runtime_error"));
        assert!(receipt.finished_at.is_some());
        let runs = memory.list_agent_runs(&session, 10, false).await.unwrap();
        let row = runs.iter().find(|run| run.run_id == "run-1").unwrap();
        assert_eq!(row.status, "interrupted");
        assert!(row.error.as_deref().unwrap().contains("await-point drop"));

        let events = memory
            .read_agent_run_events_after("s", 0, 100)
            .await
            .unwrap();
        assert!(
            events
                .iter()
                .any(|event| event.run_id == "run-1" && event.name == "oxloop.finished"),
            "the terminal event is persisted for the timeline"
        );

        let meta = memory.get_session_metadata(&session).await.unwrap();
        assert_eq!(
            shared::types::last_run_status(&meta).as_deref(),
            Some("interrupted"),
            "the dropped run settles the session's status, not just its own row"
        );
        let wave = memory
            .get_swarm_run("run-1")
            .await
            .unwrap()
            .expect("the wave row survives");
        assert_eq!(
            wave.status, "interrupted",
            "a chat-path wave's row shares the run id and must settle with it"
        );
    }

    /// A run future that dies without reaching a terminal
    /// cleanup site must not leave its active-run registration behind — the
    /// leaked entry made every later send 409 with nothing to stop.
    #[tokio::test]
    async fn dropped_guard_clears_the_dead_runs_registrations() {
        let active_runs = Arc::new(RwLock::new(HashMap::new()));
        let cancellations = Arc::new(RwLock::new(HashMap::new()));
        active_runs
            .write()
            .await
            .insert("s".to_string(), run_state("s", "run-1"));
        cancellations
            .write()
            .await
            .insert("s".to_string(), Arc::new(AtomicBool::new(false)));

        drop(guard(&active_runs, &cancellations, "s", "run-1"));

        assert!(active_runs.read().await.get("s").is_none());
        assert!(cancellations.read().await.get("s").is_none());
    }

    #[tokio::test]
    async fn dropped_guard_never_touches_a_newer_runs_registration() {
        let active_runs = Arc::new(RwLock::new(HashMap::new()));
        let cancellations = Arc::new(RwLock::new(HashMap::new()));
        active_runs
            .write()
            .await
            .insert("s".to_string(), run_state("s", "run-2"));
        cancellations
            .write()
            .await
            .insert("s".to_string(), Arc::new(AtomicBool::new(false)));

        // The stale guard is keyed to run-1; the session now holds run-2.
        drop(guard(&active_runs, &cancellations, "s", "run-1"));

        assert_eq!(active_runs.read().await.get("s").unwrap().run_id, "run-2");
        assert!(cancellations.read().await.get("s").is_some());
    }

    #[tokio::test]
    async fn defused_guard_leaves_the_registration_in_place() {
        let active_runs = Arc::new(RwLock::new(HashMap::new()));
        let cancellations = Arc::new(RwLock::new(HashMap::new()));
        active_runs
            .write()
            .await
            .insert("s".to_string(), run_state("s", "run-1"));

        guard(&active_runs, &cancellations, "s", "run-1").defuse();

        assert!(active_runs.read().await.get("s").is_some());
    }
}

#[cfg(test)]
mod failover_pair_tests {
    use super::*;

    fn route(requested: Option<&str>, selected: &str) -> AgentRouteContext {
        AgentRouteContext {
            thread_id: "s".to_string(),
            route_mode: "manual".to_string(),
            requested_agent: requested.map(ToString::to_string),
            selected_agent: selected.to_string(),
        }
    }

    #[test]
    fn the_same_agent_serving_is_not_a_failover() {
        assert_eq!(failover_pair(&route(Some("longcat"), "longcat")), None);
    }

    #[test]
    fn a_fallback_serving_the_turn_is_a_failover() {
        assert_eq!(
            failover_pair(&route(Some("longcat"), "ling")),
            Some(("longcat", "ling"))
        );
    }

    #[test]
    fn an_unpinned_or_auto_send_is_not_a_failover() {
        assert_eq!(failover_pair(&route(None, "ling")), None);
        assert_eq!(failover_pair(&route(Some(""), "ling")), None);
    }
}

#[cfg(test)]
mod hold_note_tests {
    use super::*;

    fn event(name: &str, iteration: Option<usize>, message: &str) -> OxLoopEvent {
        OxLoopEvent::new(name, iteration, message)
    }

    #[test]
    fn every_registry_nudge_reads_as_one_hold_label() {
        // A hold persists a label-only system note, and the desktop renders it
        // as the divider between turns: the label must name the gate in words.
        // An event name leaking through (`oxloop.delegation.nudge`) reads as
        // harness noise exactly where the operator looks for what happened.
        for gate in crate::runner::holds::HOLD_GATES {
            if !gate.event.ends_with(".nudge") {
                continue;
            }
            let (label, _) = hold_note(&event(gate.event, Some(3), "reason"))
                .unwrap_or_else(|| panic!("`{}` must read as a hold", gate.event));
            assert!(label.starts_with("Loop hold: "), "{label}");
            let name = label.trim_start_matches("Loop hold: ");
            assert!(
                !name.is_empty(),
                "`{}` produced an empty gate name",
                gate.event
            );
            assert!(!name.contains("oxloop"), "`{label}` leaks the event prefix");
            assert!(
                !name.contains('_') && !name.contains('.'),
                "`{label}` leaks event syntax"
            );
        }
    }

    #[test]
    fn the_exhausted_fallback_is_a_hold_and_telemetry_is_not() {
        assert!(hold_note(&event("oxloop.context.exhausted", Some(2), "at budget")).is_some());
        assert!(hold_note(&event(
            "oxloop.completion_gate.nudge",
            Some(1),
            "open todos"
        ))
        .is_some());
        assert!(hold_note(&event("oxloop.usage.captured", None, "tokens")).is_none());
    }

    #[test]
    fn the_detail_names_the_iteration_then_the_reason() {
        let (_, detail) = hold_note(&event(
            "oxloop.verification.nudge",
            Some(7),
            "run the suite",
        ))
        .expect("a hold");
        assert_eq!(detail.as_deref(), Some("iteration 7 — run the suite"));

        let (_, detail) =
            hold_note(&event("oxloop.verification.nudge", None, "run the suite")).expect("a hold");
        assert_eq!(detail.as_deref(), Some("run the suite"));

        let (_, detail) =
            hold_note(&event("oxloop.verification.nudge", Some(7), "   ")).expect("a hold");
        assert_eq!(detail, None);
    }
}
