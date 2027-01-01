//! Session-context helpers for the OxLoop runner: workspace paths,
//! session overrides (approval policy, sandbox), recovery routing,
//! autonomy preamble composition, and attachment image inputs.

use super::*;

impl Agent {
    pub(crate) async fn session_workspace(&self, session_id: &SessionId) -> PathBuf {
        let selected = {
            let memory = self.memory.as_ref();
            memory
                .get_session_metadata(session_id)
                .await
                .and_then(|meta| {
                    meta.metadata
                        .get(SESSION_PROJECT_ROOT_KEY)
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(str::to_string)
                })
                .map(PathBuf::from)
        };

        selected
            .filter(|path| path.is_absolute())
            .map(|path| {
                // Canonicalize so the macOS sandbox profile (built from this
                // path) matches the real on-disk location. macOS symlinks /var
                // -> /private/var, so a non-canonical temp path like
                // /var/folders/... produces a sandbox `(literal "/var/...")`
                // rule that never matches the actual /private/var/... access,
                // and every file read inside the workspace fails with
                // "Operation not permitted". Canonicalizing fixes both the
                // sandbox allow-rules and the workspace-escape check. If the
                // path can't be resolved (rare — removed between turns), keep
                // the original so the failure surfaces rather than silently
                // switching to the configured workspace.
                path.canonicalize().unwrap_or(path)
            })
            .unwrap_or_else(|| self.config.agent.workspace.clone())
    }

    pub(crate) async fn session_has_project_root(&self, session_id: &SessionId) -> bool {
        self.memory
            .get_session_metadata(session_id)
            .await
            .and_then(|metadata| {
                metadata
                    .metadata
                    .get(SESSION_PROJECT_ROOT_KEY)
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(|_| true)
            })
            .unwrap_or(false)
    }

    /// The suite evidence earlier runs in this session left behind: which
    /// commands ran a suite, and the content hash of the source they covered.
    /// An absent or unreadable record reads as empty, the direction that
    /// leaves the verification hold armed.
    pub(crate) async fn session_suite_evidence(
        &self,
        session_id: &SessionId,
    ) -> shared::types::SuiteEvidence {
        self.memory
            .get_session_metadata(session_id)
            .await
            .map(|metadata| shared::types::session_suite_evidence(&metadata))
            .unwrap_or_default()
    }

    /// Record what a finished run verified, so a later send that changed
    /// nothing is not held to re-run a suite that already passed. Only a run
    /// that exercised a suite contributes; a run that skipped verification
    /// vouches for nothing.
    pub(crate) async fn record_suite_evidence(
        &self,
        session_id: &SessionId,
        workspace: &std::path::Path,
        exec_commands: &[String],
        evidence: &VerificationEvidence,
    ) {
        let Some(record) = suite_evidence_from(workspace, exec_commands, evidence) else {
            return;
        };
        let mut merged = self.session_suite_evidence(session_id).await;
        for command in record.commands {
            if !merged.commands.contains(&command) {
                merged.commands.push(command);
            }
        }
        merged.files.extend(record.files);
        if let Err(error) = self
            .memory
            .update_session_metadata(session_id, |metadata| {
                shared::types::apply_suite_evidence(metadata, &merged)
            })
            .await
        {
            tracing::warn!(
                session = %session_id,
                error = %error,
                "could not record suite evidence; the next send may re-hold"
            );
        }
    }

    /// Apply one configured recovery route. The route is resolved from the
    /// durable SQLite profile catalog at the recovery boundary, so changing a
    /// profile affects the next recovery event without rebuilding agents.
    /// Consult is intentionally the only escalation primitive: it is bounded
    /// and its child run is already scoped without Consult/Swarm recursion.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn apply_recovery_route(
        &self,
        request: &PromptRunRequest<'_>,
        llm_messages: &mut Vec<ChatMessage>,
        event: shared::recovery::RecoveryEvent,
        invocation: u8,
        replacements: &[(&str, &str)],
        context: Option<String>,
        iteration: Option<usize>,
    ) -> Result<()> {
        // Recovery nudges are best-effort: a misconfigured profile (none active,
        // unknown id, missing prompt asset, no Consult broker wired into the
        // run, etc.) should skip the nudge and let the run continue, not
        // hard-fail it. We run the real derivation in an inner function that
        // returns the same `Result<()>`, then convert recoverable
        // misconfiguration errors into a warn-log + early `Ok(())` here
        // Only genuinely unexpected errors propagate.
        match self
            .apply_recovery_route_inner(
                request,
                llm_messages,
                event,
                invocation,
                replacements,
                context,
                iteration,
            )
            .await
        {
            Ok(()) => Ok(()),
            Err(error) => {
                tracing::warn!(
                    target: "oxloop.recovery",
                    session = %request.session_id,
                    event = %event.as_str(),
                    error = %error,
                    "skipping recovery nudge (misconfigured route); run continues",
                );
                Ok(())
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn apply_recovery_route_inner(
        &self,
        request: &PromptRunRequest<'_>,
        llm_messages: &mut Vec<ChatMessage>,
        event: shared::recovery::RecoveryEvent,
        invocation: u8,
        replacements: &[(&str, &str)],
        context: Option<String>,
        iteration: Option<usize>,
    ) -> Result<()> {
        let profile_id = self
            .memory
            .get_session_metadata(request.session_id)
            .await
            .and_then(|meta| {
                meta.metadata
                    .get(shared::recovery::SESSION_RECOVERY_PROFILE_KEY)
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            })
            .or(self.memory.active_recovery_profile_id().await?);
        let profile_id = profile_id.ok_or_else(|| {
            Error::Memory(
                "no active recovery profile is configured; select one in Harness Settings"
                    .to_string(),
            )
        })?;
        let row = self
            .memory
            .get_recovery_profile(&profile_id)
            .await?
            .ok_or_else(|| Error::Memory(format!("unknown recovery profile '{profile_id}'")))?;
        let routes: std::collections::BTreeMap<
            shared::recovery::RecoveryEvent,
            shared::recovery::RecoveryRoute,
        > = serde_json::from_str(&row.routes_json).map_err(|error| {
            Error::Memory(format!(
                "invalid routes for recovery profile '{profile_id}': {error}"
            ))
        })?;
        let routes = backfill_missing_routes(routes);
        let profile = shared::recovery::RecoveryProfile {
            id: row.id,
            display_name: row.display_name,
            description: row.description,
            routes,
            built_in: row.built_in != 0,
            source_path: row.source_path,
        };
        profile
            .validate()
            .map_err(|error| Error::Memory(format!("invalid recovery profile: {error}")))?;
        let route = profile.route(event).ok_or_else(|| {
            Error::Memory(format!(
                "profile '{profile_id}' has no route for {}",
                event.as_str()
            ))
        })?;
        if route.remaining(invocation) == 0 {
            // The route's cap is spent: the nudge is skipped, and the skip
            // is observable — the runner's counters already counted this
            // firing, so the transcript must never claim a nudge the model
            // did not receive (the invisible double cap).
            let skip_event_name = format!("oxloop.{}.skipped_cap", event.as_str());
            self.push_oxloop_event(
                request.session_id,
                OxLoopEvent::new(
                    &skip_event_name,
                    iteration,
                    format!(
                        "Recovery route {} capped at {} firings; nudge skipped",
                        event.as_str(),
                        route.max_invocations
                    ),
                ),
            )
            .await;
            return Ok(());
        }
        let prompt_asset = self
            .memory
            .get_prompt_asset(&route.prompt_asset_id)
            .await?
            .ok_or_else(|| {
                Error::Memory(format!(
                    "recovery route '{}' references missing prompt asset '{}'",
                    event.as_str(),
                    route.prompt_asset_id
                ))
            })?;
        let prompt = crate::prompts::render(&prompt_asset.body, replacements);
        let target = match &route.consult_target {
            None | Some(shared::recovery::ConsultTarget::Default) => None,
            Some(shared::recovery::ConsultTarget::Agent(name)) => Some(name.clone()),
            Some(shared::recovery::ConsultTarget::Role(role)) => {
                let mut candidates = self
                    .config
                    .multi_agent
                    .agents
                    .iter()
                    .filter(|(_, profile)| match role.as_str() {
                        "big" => profile.role == llm_providers::AgentRole::Big,
                        "small" => profile.role == llm_providers::AgentRole::Small,
                        _ => false,
                    })
                    .map(|(name, _)| name.clone())
                    .collect::<Vec<_>>();
                candidates.sort();
                Some(candidates.into_iter().next().ok_or_else(|| {
                    Error::Agent(format!(
                        "recovery route '{}' requested role '{}' but no matching agent is configured",
                        event.as_str(),
                        role
                    ))
                })?)
            }
        };
        let mode = route.mode.clone();
        match mode {
            shared::recovery::RecoveryMode::Nudge => {
                llm_messages.push(ChatMessage::text("system", prompt));
            }
            shared::recovery::RecoveryMode::Consult => {
                let broker = request
                    .bindings
                    .as_ref()
                    .and_then(|bindings| bindings.consult.as_ref())
                    .ok_or_else(|| {
                        Error::Agent(format!(
                            "recovery route '{}' requires Consult, but this run has no Consult broker",
                            event.as_str()
                        ))
                    })?;
                let approval_policy = request
                    .bindings
                    .as_ref()
                    .and_then(|bindings| bindings.approval_policy_override)
                    .or(self
                        .session_approval_policy_override(request.session_id)
                        .await)
                    .unwrap_or(self.config.security.approval_policy);
                let approval_policy = match approval_policy {
                    config::ApprovalPolicy::Prompt => "prompt",
                    config::ApprovalPolicy::Workspace => "workspace",
                    config::ApprovalPolicy::Unattended => "unattended",
                };
                let consult = broker
                    .consult(
                        shared::consult::ConsultSession {
                            parent_session_id: request.session_id.clone(),
                            parent_run_id: request
                                .bindings
                                .as_ref()
                                .map(|bindings| bindings.run_id.clone()),
                            approval_policy: approval_policy.to_string(),
                            run_id: request
                                .bindings
                                .as_ref()
                                .map(|bindings| bindings.run_id.clone()),
                        },
                        shared::consult::ConsultRequest {
                            question: prompt.clone(),
                            context,
                            target_profile: target.clone(),
                        },
                    )
                    .await?;
                let guidance = consult.final_response.ok_or_else(|| {
                    Error::Agent(format!(
                        "Consult recovery for '{}' returned no final guidance ({:?})",
                        event.as_str(),
                        consult.status
                    ))
                })?;
                let wrapper = self
                    .memory
                    .get_prompt_asset("runtime/oxloop-consult-recovery")
                    .await?
                    .ok_or_else(|| {
                        Error::Memory(
                            "missing prompt asset 'runtime/oxloop-consult-recovery'".to_string(),
                        )
                    })?;
                let event_name = event.as_str();
                let wrapped_guidance = crate::prompts::render(
                    &wrapper.body,
                    &[("{event}", event_name), ("{guidance}", &guidance)],
                );
                llm_messages.push(ChatMessage::text("system", wrapped_guidance));
            }
        }
        self.push_oxloop_event(
            request.session_id,
            OxLoopEvent::new(
                "oxloop.recovery",
                iteration,
                format!(
                    "Recovery profile '{}' applied {} route{}",
                    profile_id,
                    match &route.mode {
                        shared::recovery::RecoveryMode::Nudge => "nudge",
                        shared::recovery::RecoveryMode::Consult => "Consult",
                    },
                    target
                        .as_deref()
                        .map(|name| format!(" to {name}"))
                        .unwrap_or_default()
                ),
            )
            .with_payload(serde_json::json!({
                "profile": profile_id,
                "event": event.as_str(),
                "mode": route.mode,
                "target": target,
                "prompt_asset_id": &route.prompt_asset_id,
            })),
        )
        .await;
        Ok(())
    }

    /// Persist a held prose turn (exhausted-context fallback, completion gate,
    /// verification nudge, narration nudge): the model's prose goes back in
    /// front of itself for the re-fetched turn, and the transcript row is
    /// appended with the turn's reasoning (and its wall clock) attached. A held
    /// turn is a real billed turn — dropping its reasoning here once lost a
    /// 12,069-reasoning-token thinking phase to a 0-char transcript row (flappy
    /// -synthwave postmortem, iter 5), invisible to every downstream reader of
    /// the session history. Empty prose pushes/persists nothing, matching the
    /// previous inline guard.
    pub(crate) async fn append_held_assistant_turn(
        &self,
        session_id: &SessionId,
        llm_messages: &mut Vec<ChatMessage>,
        prose: String,
        reasoning_content: Option<String>,
        reasoning_ms: Option<u64>,
    ) {
        if prose.trim().is_empty() {
            return;
        }
        llm_messages.push(ChatMessage {
            role: "assistant".to_string(),
            content: MessageContent::text(&prose),
            reasoning_content: reasoning_content.clone(),
            ..Default::default()
        });
        let mut message = Message::assistant(prose);
        message.reasoning_content = reasoning_content;
        message.reasoning_ms = reasoning_ms;
        message.model = Some(self.llm.model().to_string());
        // C4: the persisted row carries the hold so the transcript can
        // render it as held rather than as an ordinary answer.
        message.held = true;
        self.memory.append_message(session_id, message).await;
    }

    /// Persist one harness note — the transcript's third voice. A nudge is
    /// something the loop said to the model, not something the operator or the
    /// assistant said to them, so it lands as a system note: the desktop
    /// renders it as the divider box between the turns it belongs to, and it
    /// never reads as chat the operator has to interpret as their own words.
    ///
    /// Label-only on purpose. The first line is the label the divider shows
    /// (the rest rides the hover), while the directive itself rides
    /// `llm_messages` for the rest of this run only: a persisted copy of every
    /// nudge's full imperative would re-nag each later turn out of history
    /// rather than record that the hold happened.
    pub(crate) async fn persist_harness_note(
        &self,
        session_id: &SessionId,
        label: &str,
        detail: Option<&str>,
    ) {
        let content = match detail.map(str::trim).filter(|detail| !detail.is_empty()) {
            Some(detail) => format!("{label} — {detail}"),
            None => label.to_string(),
        };
        self.memory
            .append_message(session_id, Message::system(content))
            .await;
    }

    /// Read the per-session approval-policy override (`oxagent.approval_policy`)
    /// and parse it to [`config::ApprovalPolicy`]. Returns `None` when the key
    /// is unset (fall back to the configured policy) or when the stored value
    /// doesn't deserialize — a malformed override never crashes a run, it just
    /// logs and falls back. This is the dogfooding dial: a session pinned to
    /// the OxAgent repo can run `Unattended` on a worktree without loosening the
    /// global default for every other session.
    pub(crate) async fn session_approval_policy_override(
        &self,
        session_id: &SessionId,
    ) -> Option<config::ApprovalPolicy> {
        let raw = {
            let memory = self.memory.as_ref();
            memory
                .get_session_metadata(session_id)
                .await
                .and_then(|meta| shared::types::approval_policy_override(&meta).map(str::to_string))
        };
        let raw = raw?;
        match serde_json::from_value::<config::ApprovalPolicy>(serde_json::Value::String(
            raw.clone(),
        )) {
            Ok(policy) => Some(policy),
            Err(error) => {
                tracing::warn!(
                    session_id = %session_id,
                    value = %raw,
                    error = %error,
                    "ignoring malformed approval_policy override; falling back to configured policy"
                );
                None
            }
        }
    }

    /// Resolve the per-session sandbox-mode override (`oxagent.sandbox_mode`),
    /// falling back to `None` ("use the configured mode") when unset or
    /// unrecognized. Mirrors [`session_approval_policy_override`].
    ///
    /// Enforces the FullAccess-requires-network-policy invariant at resolve
    /// time: the config-load validator (`Config::validate`) rejects a global
    /// `full-access` without `network_policy.enabled = true`, but a per-session
    /// override bypasses that check. Re-validating here means a session can't
    /// escalate itself to full-access and silently gain uncontrolled network
    /// access the operator never enabled — it logs and falls back instead.
    pub(crate) async fn session_sandbox_mode_override(
        &self,
        session_id: &SessionId,
    ) -> Option<config::SandboxMode> {
        let raw = {
            let memory = self.memory.as_ref();
            memory
                .get_session_metadata(session_id)
                .await
                .and_then(|meta| shared::types::sandbox_mode_override(&meta).map(str::to_string))
        };
        let raw = raw?;
        let mode = match serde_json::from_value::<config::SandboxMode>(serde_json::Value::String(
            raw.clone(),
        )) {
            Ok(mode) => mode,
            Err(error) => {
                tracing::warn!(
                    session_id = %session_id,
                    value = %raw,
                    error = %error,
                    "ignoring malformed sandbox_mode override; falling back to configured mode"
                );
                return None;
            }
        };
        // Re-validate the FullAccess-requires-network-policy invariant the
        // config-load validator enforces. A per-session override otherwise
        // bypasses it; rather than let a session silently escalate, fall back
        // (and log) so the operator sees the misconfiguration.
        if matches!(mode, config::SandboxMode::FullAccess)
            && !self.config.security.network_policy.enabled
        {
            tracing::warn!(
                session_id = %session_id,
                "ignoring per-session sandbox_mode = full-access override; \
                 security.network_policy.enabled is false (full-access requires it). \
                 Falling back to the configured sandbox mode."
            );
            return None;
        }
        Some(mode)
    }

    /// Resolve the per-session additional-workspace roots
    /// (`oxagent.additional_workspaces`), falling back to the configured
    /// `[agent] additional_workspaces` when the key is unset, `null`, or
    /// invalid. Mirrors [`session_approval_policy_override`]: a malformed
    /// override never crashes a run — it logs and falls back. Both sources go
    /// through `config::normalize_additional_workspaces`, so the override can
    /// never widen past the rules the config knob obeys (absolute, no
    /// masked-state overlap, the 8-root cap).
    pub(crate) async fn session_additional_workspaces(
        &self,
        session_id: &SessionId,
    ) -> Vec<PathBuf> {
        let raw = {
            let memory = self.memory.as_ref();
            memory
                .get_session_metadata(session_id)
                .await
                .and_then(|meta| shared::types::additional_workspaces_override(&meta))
        };
        let Some(entries) = raw else {
            return self.configured_additional_workspaces();
        };
        match config::normalize_additional_workspaces(
            &entries,
            &config::masked_state_dir_candidates(),
        ) {
            Ok(roots) => roots,
            Err(error) => {
                tracing::warn!(
                    session_id = %session_id,
                    entries = ?entries,
                    error = %error,
                    "ignoring malformed additional_workspaces override; falling back to configured roots"
                );
                self.configured_additional_workspaces()
            }
        }
    }

    /// The configured `[agent] additional_workspaces`, normalized. The config
    /// loader already validated it, so a failure here degrades to "workspace
    /// only" rather than blocking the run.
    fn configured_additional_workspaces(&self) -> Vec<PathBuf> {
        config::normalize_additional_workspaces(
            &self.config.agent.additional_workspaces,
            &config::masked_state_dir_candidates(),
        )
        .unwrap_or_default()
    }

    /// Build the one-line dynamic autonomy preamble for this session: a concise
    /// system message stating the resolved approval policy and sandbox mode so
    /// the model can plan around its autonomy level up front (e.g. "commands and
    /// writes will pause for approval" or "running full-access on the host")
    /// rather than discovering it reactively from tool errors.
    ///
    /// Returns `None` when both settings resolve to their defaults AND neither
    /// is overridden — the common case — so the prompt stays lean for the
    /// majority of runs. Any override, or any non-default configured value,
    /// produces the line.
    pub(crate) async fn build_autonomy_preamble(&self, session_id: &SessionId) -> Option<String> {
        let approval_override = self.session_approval_policy_override(session_id).await;
        let sandbox_override = self.session_sandbox_mode_override(session_id).await;
        let approval = approval_override.unwrap_or(self.config.security.approval_policy);
        let sandbox = sandbox_override.unwrap_or(self.config.security.sandbox_mode);
        // Omit the line entirely when everything is at the built-in defaults
        // (Prompt + NonMain) with no override — the model doesn't need the
        // heads-up for the most common configuration.
        let approval_is_default = matches!(approval, config::ApprovalPolicy::Prompt);
        let sandbox_is_default = matches!(sandbox, config::SandboxMode::NonMain);
        if approval_override.is_none()
            && sandbox_override.is_none()
            && approval_is_default
            && sandbox_is_default
        {
            return None;
        }
        // Full Access is the composed state, not a third dial: when both
        // dials are at max, name it and state the composed grant in one line.
        // The per-dial clauses understate the pair — "authorized commands"
        // hides that unlisted commands run too — so the model must hear the
        // real contract.
        if matches!(approval, config::ApprovalPolicy::Unattended)
            && matches!(sandbox, config::SandboxMode::FullAccess)
        {
            return Some(
                "Full Access (operator-trusted): all commands run unsandboxed on the host with \
                 your credentials; writes and plans run without approval."
                    .to_string(),
            );
        }
        let approval_desc = match approval {
            config::ApprovalPolicy::Prompt => "file writes and commands pause for approval",
            config::ApprovalPolicy::Workspace => {
                "writes inside the workspace are automatic; commands pause for approval"
            }
            config::ApprovalPolicy::Unattended => {
                "writes and authorized commands run automatically (YOLO)"
            }
        };
        let sandbox_desc = match sandbox {
            config::SandboxMode::Off => "unsandboxed",
            config::SandboxMode::NonMain => "sandboxed to the workspace",
            config::SandboxMode::All => "sandboxed to the workspace",
            config::SandboxMode::FullAccess => "full-access on the host with git/ssh/gh auth",
        };
        Some(format!(
            "Running with approval_policy={:?}, sandbox={:?}: {approval_desc}; {sandbox_desc}. Stay within these bounds; don't work around an approval pause.",
            approval, sandbox,
        ))
    }

    /// Resolve the per-session generation-setting overrides into effective
    /// values, falling back to the agent config for any that are unset. These
    /// are the settings read inside sync prompt-build helpers (compact_mode,
    /// send_reasoning_in_history, max_history_window, max_tool_output_chars)
    /// that can't read session
    /// metadata themselves — so they're resolved once here (the async boundary)
    /// and threaded in as a [`SessionOverrides`]. Mirrors
    /// [`session_approval_policy_override`] but bundles four fields. The
    /// cascade is session → provider config → built-in default: an unset key
    /// yields `None`, which `.unwrap_or` resolves to the config value baked into
    /// the agent's frozen config Arc.
    pub(crate) async fn session_overrides(&self, session_id: &SessionId) -> SessionOverrides {
        let memory = self.memory.as_ref();
        let meta = memory.get_session_metadata(session_id).await;
        // Loop-posture cascade: session override → config → built-in
        // default. An unknown metadata value can only arrive by hand-editing
        // (the API rejects unknown names) — warn and defer to the config
        // tier rather than silently picking one, and never hard-fail the
        // run's start over free-form metadata.
        let loop_posture = meta
            .as_ref()
            .and_then(shared::types::loop_posture_override)
            .map(|raw| serde_json::from_value::<config::Posture>(serde_json::Value::String(raw)))
            .transpose()
            .unwrap_or_else(|error| {
                tracing::warn!(
                    %error,
                    "invalid oxagent.loop_posture override; deferring to [agent.loop] posture"
                );
                None
            })
            .unwrap_or(self.config.agent.loop_config.posture);
        let roster = meta.as_ref().and_then(shared::types::grug_roster_override);
        let swarm_tools = meta
            .as_ref()
            .and_then(shared::types::swarm_tools_override)
            .unwrap_or(false);
        let surface = roster
            .as_ref()
            .map(shared::types::GrugRoster::surface)
            .unwrap_or_default();
        // Resolve once so the prompt and the dispatched tools always agree. Inheriting
        // On is a chat preference, not a launch stamp or permission to use the board.
        let grug_surface = match surface {
            GrugSurface::Auto
                if self.config.swarm.enabled
                    && self.config.swarm.default_on
                    && !meta.as_ref().is_some_and(|m| m.parent_session_id.is_some()) =>
            {
                GrugSurface::On
            }
            other => other,
        };
        let compaction_pruned_cap = meta.as_ref().and_then(shared::types::compaction_pruned_cap);
        SessionOverrides {
            loop_posture,
            compaction_pruned_cap,
            // Auto-compaction level cascade: explicit session override first,
            // else the agent config. Resolved here so the pressure trigger,
            // the D1 clearance, and the meter read one number and none of
            // them re-derives the fallback.
            compression_threshold: meta
                .as_ref()
                .and_then(shared::types::compression_threshold_override)
                .unwrap_or(self.config.agent.loop_config.compression_threshold),
            compact_mode: meta
                .as_ref()
                .and_then(shared::types::compact_mode_override)
                .unwrap_or(self.config.agent.compact_mode),
            send_reasoning_in_history: meta
                .as_ref()
                .and_then(shared::types::send_reasoning_in_history_override)
                .unwrap_or(self.config.agent.send_reasoning_in_history),
            // Replay-window cascade: explicit session override first, then —
            // ONLY for later goal-channel runs (the entrypoint flips
            // goal_autonomous before builders run, but the resolution here
            // still bakes the base value; the autonomous lever is folded in
            // at compile time in `compile_history`) — the `[goal]` lever,
            // else the agent config.
            reasoning_replay_window: meta
                .as_ref()
                .and_then(shared::types::reasoning_replay_window_override),
            max_history_window: meta
                .as_ref()
                .and_then(shared::types::max_history_window_override)
                .unwrap_or(self.config.agent.max_history_window)
                .max(1),
            // The default value means "auto": the effective cap scales with the
            // configured context window (see `effective_tool_output_cap`). The
            // session override and any non-default config value pin it.
            max_tool_output_chars: super::support::effective_tool_output_cap(
                meta.as_ref()
                    .and_then(shared::types::max_tool_output_chars_override)
                    .unwrap_or(self.config.agent.max_tool_output_chars),
                self.config.agent.loop_config.context_window_tokens,
            ),
            // Plan mode is a pure per-session override (no agent-config default),
            // so `unwrap_or(false)` is the built-in "off". The plan-approval gate
            // clears this metadata key on approval; re-calling this resolver then
            // reads `false`, which is how the post-approval run gets the full
            // tool surface back.
            plan_mode: meta
                .as_ref()
                .and_then(shared::types::plan_mode_override)
                .unwrap_or(false),
            swarm_tools,
            grug_surface,
            // Domain tools: the persisted admission set only. Keyword
            // classification on the current send folds in later, at the
            // run-start resolver (`resolve_domain_admissions`), so the
            // session metadata stays the single durable source.
            domain_admissions: meta
                .as_ref()
                .and_then(shared::types::domain_tools_admission)
                .map(|names| names.into_iter().collect())
                .unwrap_or_else(|| super::super::domain_admissions_for_config(&self.config)),
            system_prompt: meta
                .as_ref()
                .and_then(shared::types::system_prompt_override),
            // Run-scoped, never metadata: the entrypoint flips this from the
            // run channel (`goal`) before any builder consumes the struct.
            goal_autonomous: false,
            // Same rule for the pure-vision turn: the entrypoint flips it from
            // this turn's image attachment before any builder consumes it.
            image_turn_vision_only: false,
            // Repo-index conditioning, resolved from the session's own
            // workspace (the project root override, else the configured one).
            git_workspace: self
                .session_workspace(session_id)
                .await
                .join(".git")
                .exists(),
            // The armed roster for the system-prompt preamble. Read live from
            // the session's saved roster (the same source the chat binding's
            // worker cascade uses), so the prompt and the wire surface agree
            // at prep time; the run loop refines it from the bound
            // orchestrator when one exists.
            delegation_roster: self.delegation_roster_for(
                roster.as_ref(),
                swarm_tools,
                grug_surface,
            ),
            // The wave seat budget the preamble names, resolved the same way
            // `for_chat_run` resolves the wave width: roster worker_count,
            // else `[swarm] default_workers`, clamped to max_workers. The run
            // loop refreshes it from the bound orchestrator.
            delegation_worker_slots: roster
                .and_then(|roster| roster.worker_count)
                .map(|count| count as usize)
                .unwrap_or(self.config.swarm.default_workers as usize)
                .clamp(1, self.config.swarm.max_workers as usize),
        }
    }

    /// The roster names the delegation preamble advertises: the session's
    /// saved workers when the delegation family is admitted on this session's
    /// surface, else every configured profile (sorted). Empty when the family
    /// is held out, so an unarmed session pays nothing.
    fn delegation_roster_for(
        &self,
        roster: Option<&shared::types::GrugRoster>,
        swarm_tools: bool,
        grug_surface: GrugSurface,
    ) -> Vec<String> {
        if !super::swarm_gate_admits(
            "grug_agent",
            swarm_tools,
            grug_surface,
            !self.config.agent.loop_config.domain_tools_on_demand,
        ) {
            return Vec::new();
        }
        if let Some(saved) = roster
            .and_then(|r| r.workers.as_ref())
            .filter(|workers| !workers.is_empty())
        {
            return saved.clone();
        }
        let mut configured: Vec<String> = self.config.multi_agent.agents.keys().cloned().collect();
        configured.sort();
        configured
    }

    /// Run-start domain-admission resolution: union the persisted admission
    /// set with the keyword classification of the current send, persisting any
    /// newly admitted names so the run-start surface stays stable across the
    /// session's runs (a keyword admitted once is not flapped off the next
    /// time the message doesn't mention it — that would churn the provider's
    /// prefix cache). Best-effort persistence: a write failure logs and only
    /// risks a next-run flap. With `[agent.loop] domain_tools_on_demand = false`
    /// the whole domain table is admitted and nothing is gated.
    pub(crate) async fn resolve_domain_admissions(
        &self,
        session_id: &SessionId,
        message: &str,
        overrides: &mut SessionOverrides,
    ) -> HashSet<String> {
        if !self.config.agent.loop_config.domain_tools_on_demand {
            return shared::types::all_domain_tool_names().into_iter().collect();
        }
        let mut admitted = overrides.domain_admissions.clone();
        let fresh: Vec<String> = shared::types::domain_tools_for_message(message)
            .into_iter()
            .map(String::from)
            .filter(|name| !admitted.contains(name))
            .collect();
        if fresh.is_empty() {
            return admitted;
        }
        admitted.extend(fresh);
        let mut persisted: Vec<String> = admitted.iter().cloned().collect();
        persisted.sort();
        if let Err(error) = self
            .memory
            .update_session_metadata(session_id, |meta| {
                shared::types::apply_domain_tools_admission(meta, &persisted);
            })
            .await
        {
            tracing::warn!(
                session = %session_id,
                %error,
                "domain-tool admission persist failed; the next run's surface may flap"
            );
        }
        overrides.domain_admissions = admitted.clone();
        admitted
    }

    /// Resolve every inline attachment for one send: images for the `<img>`
    /// part, audio for the `input_audio` part. One call so the five send
    /// entrypoints cannot disagree about what a turn carries.
    ///
    /// `images_enabled` is the caller's image gate (a benchmark cell or a
    /// text-only profile). Audio carries its own gate inside
    /// [`Self::attachment_audio_input`], because the two are independent
    /// switches: turning images off must not silently drop an audio file the
    /// operator attached on purpose.
    pub(crate) fn turn_media(
        &self,
        workspace: &std::path::Path,
        attachments: &[MessageAttachment],
        images_enabled: bool,
    ) -> Result<TurnMedia> {
        let images = if images_enabled {
            self.attachment_image_inputs(workspace, attachments)?
        } else {
            Vec::new()
        };
        Ok(TurnMedia {
            images,
            audio: self.attachment_audio_inputs(workspace, attachments)?,
        })
    }

    /// Audio attachments resolved for the wire, or an error the operator can
    /// act on. Both refusals happen HERE, at send time, rather than becoming a
    /// provider 400 ten seconds later: an unsupported container and an oversize
    /// file are facts about the attachment the operator can fix, and a run
    /// that dies on the API's dialect teaches them nothing.
    pub(crate) fn attachment_audio_inputs(
        &self,
        workspace: &std::path::Path,
        attachments: &[MessageAttachment],
    ) -> Result<Vec<AudioInput>> {
        attachments
            .iter()
            .filter(|attachment| attachment.kind == AttachmentKind::Audio)
            .map(|attachment| self.attachment_audio_input(workspace, attachment))
            .collect()
    }

    fn attachment_audio_input(
        &self,
        workspace: &std::path::Path,
        attachment: &MessageAttachment,
    ) -> Result<AudioInput> {
        let extension = std::path::Path::new(&attachment.path)
            .extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| extension.to_ascii_lowercase())
            .unwrap_or_default();
        let Some(format) = shared::workspace::provider_audio_format(&extension) else {
            return Err(Error::Tool(format!(
                "'{}' is an audio file the model input cannot carry — the inline audio part \
                 accepts WAV and MP3. Convert it (for example `ffmpeg -i in.{} out.mp3`) and \
                 attach the result.",
                attachment.name, extension
            )));
        };
        if !self.config.agent.inline_audio {
            return Err(Error::Tool(format!(
                "'{}' is audio and cannot be sent: agent.inline_audio = false.",
                attachment.name
            )));
        }

        let path = self.resolve_attachment_path(workspace, attachment)?;
        let size = fs::metadata(&path)
            .map(|meta| meta.len() as usize)
            .map_err(|error| {
                Error::Tool(format!(
                    "Failed to read audio attachment {}: {}",
                    path.display(),
                    error
                ))
            })?;
        if size > shared::workspace::MAX_AUDIO_ATTACHMENT_BYTES {
            return Err(Error::Tool(format!(
                "'{}' is {size} bytes; the inline audio cap is {} bytes ({} MiB). Trim or \
                 compress the clip and attach it again.",
                attachment.name,
                shared::workspace::MAX_AUDIO_ATTACHMENT_BYTES,
                shared::workspace::MAX_AUDIO_ATTACHMENT_BYTES / 1024 / 1024
            )));
        }
        let bytes = fs::read(&path).map_err(|error| {
            Error::Tool(format!(
                "Failed to read audio attachment {}: {}",
                path.display(),
                error
            ))
        })?;
        Ok(AudioInput {
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
            format: format.to_string(),
            name: attachment.name.clone(),
        })
    }

    pub(crate) fn attachment_image_inputs(
        &self,
        workspace: &std::path::Path,
        attachments: &[MessageAttachment],
    ) -> Result<Vec<ImageInput>> {
        attachments
            .iter()
            .filter(|attachment| attachment.kind == AttachmentKind::Image)
            .map(|attachment| self.attachment_image_input(workspace, attachment))
            .collect()
    }

    pub(crate) fn attachment_image_input(
        &self,
        workspace: &std::path::Path,
        attachment: &MessageAttachment,
    ) -> Result<ImageInput> {
        let path = self.resolve_attachment_path(workspace, attachment)?;
        let bytes = fs::read(&path).map_err(|error| {
            Error::Tool(format!(
                "Failed to read image attachment {}: {}",
                path.display(),
                error
            ))
        })?;
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        Ok(ImageInput {
            url: format!(
                "data:{};base64,{}",
                attachment_mime_type(attachment),
                encoded
            ),
            detail: Some("auto".to_string()),
        })
    }

    pub(crate) fn resolve_attachment_path(
        &self,
        workspace: &std::path::Path,
        attachment: &MessageAttachment,
    ) -> Result<PathBuf> {
        crate::context::resolve_attachment_path(workspace, attachment)
    }
}

/// Stored recovery profiles predate event-set additions (e.g.
/// `goal_verification`, the 11th event). Missing routes backfill from the
/// repository's built-in default so an older custom profile keeps working —
/// and keeps validating — without an operator rewrite. Only the read-side
/// hydration backfills; the editor route still demands full coverage so
/// authoring stays explicit.
fn backfill_missing_routes(
    mut routes: std::collections::BTreeMap<
        shared::recovery::RecoveryEvent,
        shared::recovery::RecoveryRoute,
    >,
) -> std::collections::BTreeMap<shared::recovery::RecoveryEvent, shared::recovery::RecoveryRoute> {
    let Ok(builtins) = memory::recovery_profiles::builtin_recovery_profiles() else {
        return routes;
    };
    let Some(default) = builtins.iter().find(|p| p.id == "daily-driver") else {
        return routes;
    };
    for event in shared::recovery::RecoveryEvent::ALL {
        if let Some(route) = default.route(event) {
            routes.entry(event).or_insert_with(|| route.clone());
        }
    }
    routes
}
