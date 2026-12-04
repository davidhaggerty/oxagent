use super::*;
use crate::cli_util::load_memory;

/// Pick the session `--continue` targets from a newest-first visible id list
/// plus the session metadata map: the first non-archived entry. Hidden
/// benchmark bookkeeping sessions are already excluded by the caller's
/// `visible_sessions_store` filter. Pure so the ordering/skip contract is
/// unit-testable without a store.
pub(crate) fn pick_continue_session<'a>(
    ids: &'a [String],
    metadata: &'a std::collections::HashMap<String, runtime::memory::SessionMetadata>,
) -> Option<&'a str> {
    ids.iter()
        .find(|id| {
            metadata
                .get(*id)
                .is_some_and(|meta| !crate::render::session_is_archived(Some(meta)))
        })
        .map(String::as_str)
}

/// Resolve `--continue`: the most recently updated operator-visible,
/// non-archived session, or "main" when the store is empty / every session is
/// archived. Prints what it picked to stderr (progress, not payload — the
/// answer stream owns stdout).
async fn resolve_continue_session(config: &config::Config) -> anyhow::Result<String> {
    let memory = load_memory(config).await?;
    let ids = memory.visible_sessions_store().await?;
    let metadata = memory.all_session_metadata().await?;
    match pick_continue_session(&ids, &metadata) {
        Some(id) => {
            let title = metadata
                .get(id)
                .and_then(|meta| meta.title.as_deref())
                .unwrap_or_default();
            if title.is_empty() {
                eprintln!("Continuing most recent session: {id}");
            } else {
                eprintln!("Continuing most recent session: {id} — {title}");
            }
            Ok(id.to_string())
        }
        None => Ok("main".to_string()),
    }
}

/// One row of the `--resume` picker.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ResumeEntry {
    pub(crate) session_id: String,
    pub(crate) label: String,
}

/// How `oxagent agent` picked its session — the three selector flags are
/// mutually exclusive at the clap layer and collapse into one choice here.
pub(crate) enum SessionChoice {
    /// `--session <id>` (explicit wins).
    Explicit(String),
    /// `--continue`: the newest visible, non-archived session.
    ContinueLatest,
    /// `--resume`: interactive dialoguer picker over recent sessions.
    Resume,
    /// No selector: the historical `"main"` default.
    Default,
}

/// Build the `--resume` picker rows: the most recent visible sessions,
/// newest-first (the store's ordering), capped, with archived ones marked —
/// they remain resumable, just visually distinguished. Pure so ordering and
/// labels are unit-testable without a store or a terminal.
pub(crate) fn build_resume_entries(
    ids: &[String],
    metadata: &std::collections::HashMap<String, runtime::memory::SessionMetadata>,
    cap: usize,
) -> Vec<ResumeEntry> {
    ids.iter()
        .take(cap)
        .filter_map(|id| {
            let meta = metadata.get(id)?;
            let archived = crate::render::session_is_archived(Some(meta));
            let title = meta
                .title
                .as_deref()
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .unwrap_or("(untitled)");
            let updated = meta.updated_at.format("%Y-%m-%d %H:%M").to_string();
            Some(ResumeEntry {
                session_id: id.clone(),
                label: format!(
                    "{}{title} — {updated}",
                    if archived { "[archived] " } else { "" },
                ),
            })
        })
        .collect()
}

/// Picker rows from the live store: visible sessions newest-first, capped,
/// labeled via `build_resume_entries`. Shared by startup `--resume` and the
/// in-REPL `/resume`.
async fn resume_entries(config: &config::Config) -> anyhow::Result<Vec<ResumeEntry>> {
    let memory = load_memory(config).await?;
    let ids = memory.visible_sessions_store().await?;
    let metadata = memory.all_session_metadata().await?;
    Ok(build_resume_entries(&ids, &metadata, 20))
}

/// Shared dialoguer `Select::interact_opt()` result handling: Esc / 'q'
/// (`Ok(None)`) and Ctrl-C (an IO-interrupt error) are cancels → `Ok(None)`;
/// anything else is a loud failure. Both picker call sites share this so
/// their cancel semantics cannot drift.
pub(crate) fn picker_selection(
    selection: Result<Option<usize>, dialoguer::Error>,
) -> anyhow::Result<Option<usize>> {
    match selection {
        Ok(picked) => Ok(picked),
        Err(dialoguer::Error::IO(io)) if io.kind() == std::io::ErrorKind::Interrupted => Ok(None),
        Err(e) => anyhow::bail!("session picker failed: {e}"),
    }
}

/// Resolve `--resume`: an interactive dialoguer Select over recent visible
/// sessions. Non-terminal stdin is a
/// loud usage error — a piped script cannot drive a picker (use `--session`
/// or `--continue` there). An empty store is loud too; unlike `--continue`
/// there is nothing sensible to fall back to. Cancelling the picker (Esc /
/// 'q' / Ctrl-C) starts nothing — reported as
/// `Ok(None)` rather than an error.
async fn resolve_resume_session(
    config: &config::Config,
    terminal: bool,
) -> anyhow::Result<Option<String>> {
    if !terminal {
        anyhow::bail!(
            "--resume requires an interactive terminal; use --session <id> or --continue in scripts"
        );
    }
    let entries = resume_entries(config).await?;
    if entries.is_empty() {
        anyhow::bail!("no sessions to resume");
    }
    let labels: Vec<&str> = entries.iter().map(|entry| entry.label.as_str()).collect();
    let picked = picker_selection(
        dialoguer::Select::with_theme(&ColorfulTheme::default())
            .with_prompt("Resume which session?")
            .items(&labels)
            .default(0)
            .interact_opt(),
    )?;
    match picked {
        Some(index) => {
            let id = entries[index].session_id.clone();
            eprintln!("Resuming session: {id}");
            Ok(Some(id))
        }
        None => {
            eprintln!("Resume cancelled.");
            Ok(None)
        }
    }
}

/// What a REPL input line asks of `/resume`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ReplResumeInput {
    /// Not `/resume` — fall through to normal dispatch.
    NotResume,
    /// Bare `/resume` — open the interactive picker.
    Picker,
    /// `/resume <id>` — switch directly. Unvalidated: like `--session <id>`,
    /// an unknown id starts a fresh session lazily on the next message.
    Explicit(String),
}

/// Classify a REPL line for the `/resume` interception. Pure so the
/// fall-through/picker/explicit split is unit-testable without a terminal.
pub(crate) fn parse_repl_resume(input: &str) -> ReplResumeInput {
    let trimmed = input.trim();
    if trimmed == "/resume" {
        return ReplResumeInput::Picker;
    }
    match trimmed.strip_prefix("/resume ") {
        Some(arg) if arg.trim().is_empty() => ReplResumeInput::Picker,
        Some(arg) => ReplResumeInput::Explicit(arg.trim().to_string()),
        None => ReplResumeInput::NotResume,
    }
}

/// In-REPL bare `/resume`: the same picker rows as startup `--resume`, but
/// cancelling (Esc / 'q' / Ctrl-C) stays on the current session instead of
/// failing — the REPL keeps running either way.
async fn repl_resume_picker(config: &config::Config) -> anyhow::Result<Option<String>> {
    let entries = resume_entries(config).await?;
    if entries.is_empty() {
        anyhow::bail!("no sessions to resume");
    }
    let labels: Vec<&str> = entries.iter().map(|entry| entry.label.as_str()).collect();
    match picker_selection(
        dialoguer::Select::with_theme(&ColorfulTheme::default())
            .with_prompt("Resume which session?")
            .items(&labels)
            .default(0)
            .interact_opt(),
    )? {
        Some(index) => Ok(Some(entries[index].session_id.clone())),
        None => Ok(None),
    }
}

/// One row of the bare-`/model` picker: the agent name to pin plus the
/// row label (markers included).
pub(crate) struct ModelEntry {
    pub(crate) model: String,
    pub(crate) label: String,
}

/// Build the bare-`/model` picker rows the same way `cmd_model`'s text list
/// does — `auto` first, then the configured agents (already name-sorted),
/// with `(current)` / `(default)` markers — so the picker and the list can
/// never disagree about what is available. Pure so the ordering and markers
/// are unit-testable without a terminal or a store.
pub(crate) fn build_model_entries(
    agent_names: &[String],
    current: Option<String>,
    default: Option<String>,
) -> Vec<ModelEntry> {
    let mut names = vec![runtime::agent::AUTO_AGENT_ID.to_string()];
    names.extend(agent_names.iter().cloned());
    names
        .iter()
        .map(|name| {
            let marker = if Some(name) == current.as_ref() {
                " (current)"
            } else if Some(name) == default.as_ref() {
                " (default)"
            } else {
                ""
            };
            ModelEntry {
                model: name.clone(),
                label: format!("{name}{marker}"),
            }
        })
        .collect()
}

/// In-REPL bare `/model`: an interactive dialoguer picker over the configured
/// agents — the CLI sibling of the desktop model chip. The runtime dispatcher
/// only prints a text list, so the REPL intercepts the bare form here.
/// Cancelling (Esc / 'q' / Ctrl-C) stays on the current agent.
async fn repl_model_picker(
    runtime: &runtime::OxAgentRuntime,
    session_id: &str,
) -> anyhow::Result<Option<String>> {
    let agents = runtime.generation().agents.clone();
    let default = agents.default_agent_name().map(str::to_string);
    let current = runtime
        .sessions()
        .metadata(&session_id.to_string())
        .await
        .as_ref()
        .and_then(|meta| runtime::agent::selected_agent(Some(meta)));
    let entries = build_model_entries(&agents.agent_names(), current, default);
    if entries.is_empty() {
        anyhow::bail!("no agents configured");
    }
    let labels: Vec<&str> = entries.iter().map(|entry| entry.label.as_str()).collect();
    match picker_selection(
        dialoguer::Select::with_theme(&ColorfulTheme::default())
            .with_prompt("Which agent?")
            .items(&labels)
            .default(0)
            .interact_opt(),
    )? {
        Some(index) => Ok(Some(entries[index].model.clone())),
        None => Ok(None),
    }
}

/// REPL history file, colocated with the resolved config (the same convention
/// as the gateway token file) so `-c` runs keep a separate history from the
/// default config.
pub(crate) fn repl_history_path(config_path: &std::path::Path) -> std::path::PathBuf {
    config_path
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .join("repl-history.log")
}

/// Build the REPL line editor. `terminal = false` (piped/scripted stdin)
/// returns `None` so the caller keeps the plain `read_line` path — scripted
/// drivers see identical I/O and script text never lands in interactive
/// history. A missing history file is the normal first run; editing works
/// without it.
pub(crate) fn repl_editor(
    terminal: bool,
    history_path: &std::path::Path,
) -> Option<rustyline::DefaultEditor> {
    use rustyline::history::History;

    if !terminal {
        return None;
    }
    let mut editor = rustyline::DefaultEditor::new().ok()?;
    let _ = editor.history_mut().set_max_len(1000);
    let _ = editor.load_history(history_path);
    Some(editor)
}

/// Send direct messages through the supporting agent runtime.
pub(crate) async fn command_agent(
    config_path: Option<PathBuf>,
    message: Option<String>,
    agent: Option<String>,
    interactive: bool,
    session_choice: SessionChoice,
    assume_yes: bool,
    full_access: bool,
) -> anyhow::Result<()> {
    // `--continue`/`--resume` conflict with `--session` (and each other) at
    // the clap layer (parse error before any runtime construction).
    let config_manager = ConfigManager::new(config_path)
        .await
        .map_err(|e| anyhow::anyhow!("Failed to load config: {}", e))?;
    let config = Arc::new(config_manager.get().await.clone());

    let runtime = runtime::RuntimeBuilder::new(config.as_ref().clone())
        .await?
        .build()
        .await?;
    // A previous CLI invocation may have been killed mid-run. Reconcile
    // interrupted runs and wedged worker states before this process drives
    // any work (same sweep the gateway runs at startup).
    match runtime.recover_startup().await {
        Ok(report) => {
            if report.benchmark_runs > 0 {
                tracing::info!(
                    count = report.benchmark_runs,
                    "Re-queued interrupted benchmark runs"
                );
            }
            if report.swarm_worktrees > 0 {
                tracing::info!(
                    count = report.swarm_worktrees,
                    "Pruned orphaned swarm worktrees on startup"
                );
            }
        }
        Err(error) => tracing::warn!(%error, "Startup recovery failed; continuing"),
    }
    let generation = runtime.generation();
    let agents = generation.agents.clone();

    // `--resume` opens the interactive picker; `--continue` resolves the
    // newest visible, non-archived session; without either the historical
    // default ("main") applies. Mutable: `/resume` in the REPL re-binds it
    // mid-session.
    let mut session_id = match session_choice {
        SessionChoice::Explicit(id) => id,
        // Cancelled picker: start nothing, exit cleanly — cancelling never
        // falls back to a session you didn't pick).
        SessionChoice::Resume => {
            match resolve_resume_session(&config, std::io::stdin().is_terminal()).await? {
                Some(id) => id,
                None => return Ok(()),
            }
        }
        SessionChoice::ContinueLatest => resolve_continue_session(&config).await?,
        SessionChoice::Default => "main".to_string(),
    };
    let channel = "cli".to_string();
    let user_id = None;

    // `--full-access`: stamp the two per-session overrides through the same
    // runtime setters the gateway PATCH routes call (`oxagent.approval_policy`
    // → unattended, `oxagent.sandbox_mode` → full-access — not a third write
    // path), then warn loudly on stderr.
    if full_access {
        let banner = enable_full_access(&runtime, &session_id, &channel).await?;
        eprintln!("{}", style::dim(&banner));
    }

    if let Some(msg) = message {
        // Single message mode. Slash commands (/goal, /plan, /status,
        // /compact, /clear, /help) are handled without an agent turn.
        // `/skill <name> [args]` forwards the loop's own directive on a
        // harness channel; the operator's line persists as their user row, so
        // a session shared with the desktop shows both voices.
        let mut msg = msg;
        let mut send_channel = channel.clone();
        match runtime::dispatch_slash_command(&runtime, &session_id, &msg, &[]).await? {
            runtime::SlashDispatch::NotACommand => {}
            runtime::SlashDispatch::Forward {
                message,
                channel: forwarded_channel,
                operator_message,
            } => {
                if let Some(forwarded_channel) = forwarded_channel {
                    send_channel = forwarded_channel;
                }
                if let Some(operator_message) = operator_message {
                    runtime
                        .sessions()
                        .append_message(&session_id, shared::types::Message::user(operator_message))
                        .await;
                }
                msg = message;
            }
            runtime::SlashDispatch::Handled { response, .. } => {
                println!("{}", response);
                return Ok(());
            }
        }
        {
            // `/auto-pick-model-for-turn` consumption: an armed session routes
            // this one message through the Brain Router and pins the winner.
            let mut agent = agent;
            if let Some(turn) = match runtime::router::take_routed_turn(
                &runtime,
                &session_id,
                &msg,
                agent.as_deref(),
            )
            .await
            {
                Ok(turn) => turn,
                Err(error) => return Err(anyhow::anyhow!(error.to_string())),
            } {
                eprintln!(
                    "{}",
                    style::dim(&format!(
                        "Auto: routed to {} ({}), pinned for this chat{}",
                        turn.decision.chosen_agent,
                        turn.decision.strategy,
                        if turn
                            .previous_agent
                            .as_deref()
                            .is_some_and(|previous| previous != turn.decision.chosen_agent)
                        {
                            " — model changed, prefix cache resets"
                        } else {
                            ""
                        }
                    ))
                );
                agent = Some(turn.decision.chosen_agent);
            }
            // Stream the turn live: answer deltas go
            // to stdout, run progress to stderr. `Sending:` is progress, so it
            // moved to stderr too — piped stdout stays pure answer.
            eprintln!("{}", style::dim(&format!("Sending: {msg}")));
            let (_selected, response) = agent_stream::stream_agent_turn(
                &agents,
                session_id.clone(),
                &msg,
                &send_channel,
                user_id,
                agent.as_deref(),
                cli_run_bindings(
                    &generation,
                    &session_id,
                    runtime.approvals().session_grants(&session_id),
                    // `-y` / `--full-access` auto-approve broker gates; None =
                    // the runner's own DB-poll broker waits for an operator
                    // like today.
                    (assume_yes || full_access).then(|| std::sync::Arc::clone(runtime.store())),
                    // The REPL keeps the swarm dial as its run-scoped policy
                    // (its interactive behavior); the session dial still
                    // governs gateway-driven runs.
                    Some(generation.config.swarm.default_approval_policy),
                ),
                agent_stream::RunLabel::Single,
            )
            .await?;

            if let Some(tokens) = response.tokens_used {
                eprintln!("{}", style::dim(&format!("[{tokens} tokens]")));
            }
        }
    } else if interactive {
        // REPL mode. On a real terminal the input rides rustyline (line
        // editing + persistent history — the input-history convention:
        // up-arrow recalls prompts across invocations, persisted to
        // `repl-history.log` next to the config). Piped/scripted stdin keeps
        // the plain read_line path so scripted drivers see identical I/O and
        // script text never lands in interactive history.
        println!("OxAgent REPL - Type 'quit' or 'exit' to leave; '/help' lists slash commands; '/resume [id]' switches sessions; '/model' picks the session agent");
        println!("Session: {}", session_id);
        println!("---");

        let history_path = repl_history_path(config_manager.path());
        let mut editor = repl_editor(std::io::stdin().is_terminal(), &history_path);
        let mut consecutive_interrupts = 0;

        loop {
            let raw_input = match editor.as_mut() {
                Some(ed) => match ed.readline("You: ") {
                    Ok(line) => {
                        // Record accepted non-empty lines explicitly —
                        // rustyline's auto_add_history flag did not persist
                        // entries in v18, so this is the single write path.
                        if !line.trim().is_empty() {
                            let _ = ed.add_history_entry(line.as_str());
                        }
                        line
                    }
                    Err(rustyline::error::ReadlineError::Interrupted) => {
                        // Ctrl-C discards the in-progress line; a second
                        // consecutive press leaves the REPL (terminal
                        // muscle memory).
                        consecutive_interrupts += 1;
                        if consecutive_interrupts == 1 {
                            println!("(Ctrl-C again or 'quit' to exit)");
                        }
                        if consecutive_interrupts >= 2 {
                            break;
                        }
                        continue;
                    }
                    Err(rustyline::error::ReadlineError::Eof) => break,
                    Err(e) => return Err(anyhow::anyhow!("REPL input error: {}", e)),
                },
                None => {
                    print!("You: ");
                    std::io::stdout().flush()?;

                    let mut input = String::new();
                    // 0 bytes = EOF: leave instead of re-prompting forever.
                    if std::io::stdin().read_line(&mut input)? == 0 {
                        break;
                    }
                    input
                }
            };
            consecutive_interrupts = 0;
            let input = raw_input.trim();

            if input.is_empty() {
                continue;
            }

            if input.eq_ignore_ascii_case("quit") || input.eq_ignore_ascii_case("exit") {
                break;
            }

            // `/resume` switches sessions mid-REPL without leaving — the
            // in-session sibling of `--resume`. Intercepted before dispatch
            // because the runtime slash dispatcher doesn't know it.
            match parse_repl_resume(input) {
                ReplResumeInput::NotResume => {}
                ReplResumeInput::Picker => {
                    let picked = if std::io::stdin().is_terminal() {
                        repl_resume_picker(&config).await
                    } else {
                        Err(anyhow::anyhow!(
                            "'/resume' picker needs an interactive terminal — use '/resume <id>'"
                        ))
                    };
                    match picked {
                        Ok(Some(id)) if id != session_id => {
                            session_id = id;
                            println!("Session: {}", session_id);
                        }
                        Ok(_) => println!("Still on session: {}", session_id),
                        Err(e) => println!("Error: {}", e),
                    }
                    continue;
                }
                ReplResumeInput::Explicit(id) => {
                    if id != session_id {
                        session_id = id;
                    }
                    println!("Session: {}", session_id);
                    continue;
                }
            }

            // Bare `/model` opens an interactive agent picker on a terminal —
            // the runtime dispatcher only prints a text list, and the picker
            // is REPL-local chrome (single-message mode keeps the list). On a
            // piped REPL the bare form falls through to the dispatcher, so
            // scripted `/model` keeps its read-only list output. The picked
            // name is dispatched through the same `/model <name>` handler as
            // a typed pin, so resolution and confirmation can't drift.
            if input == "/model" && std::io::stdin().is_terminal() {
                match repl_model_picker(&runtime, &session_id).await {
                    Ok(Some(model)) => {
                        match runtime::dispatch_slash_command(
                            &runtime,
                            &session_id,
                            format!("/model {model}").as_str(),
                            &[],
                        )
                        .await
                        {
                            Ok(runtime::SlashDispatch::Handled { response, .. }) => {
                                println!("{response}");
                            }
                            Ok(runtime::SlashDispatch::Forward { message, .. }) => {
                                println!("{message}");
                            }
                            Ok(runtime::SlashDispatch::NotACommand) => {}
                            Err(e) => {
                                error!(error = %e, "Slash command error");
                                println!("Error: {e}");
                            }
                        }
                    }
                    Ok(None) => println!("Model selection cancelled."),
                    Err(e) => println!("Error: {e}"),
                }
                continue;
            }

            // Slash commands (/goal, /plan, /status, /compact, /clear, /help)
            // are handled without an agent turn. `/skill <name> [args]` forwards
            // the loop's own directive on a harness channel, with the
            // operator's line persisted as their user row beside it.
            let mut input = input.to_string();
            let mut input_channel = channel.clone();
            match runtime::dispatch_slash_command(&runtime, &session_id, input.as_str(), &[]).await
            {
                Ok(runtime::SlashDispatch::Handled { response, .. }) => {
                    println!("{}", response);
                    continue;
                }
                Ok(runtime::SlashDispatch::Forward {
                    message,
                    channel: forwarded_channel,
                    operator_message,
                }) => {
                    if let Some(forwarded_channel) = forwarded_channel {
                        input_channel = forwarded_channel;
                    }
                    if let Some(operator_message) = operator_message {
                        runtime
                            .sessions()
                            .append_message(
                                &session_id,
                                shared::types::Message::user(operator_message),
                            )
                            .await;
                    }
                    input = message;
                }
                Ok(runtime::SlashDispatch::NotACommand) => {}
                Err(e) => {
                    error!(error = %e, "Slash command error");
                    println!("Error: {}", e);
                    continue;
                }
            }

            // `/auto-pick-model-for-turn` consumption: an armed session
            // routes this one message through the Brain Router and pins the
            // winner (resets the prefix cache when the model changes).
            let mut turn_agent = agent.clone();
            if let Some(turn) = match runtime::router::take_routed_turn(
                &runtime,
                &session_id,
                &input,
                agent.as_deref(),
            )
            .await
            {
                Ok(turn) => turn,
                Err(error) => {
                    println!("Error: {}", error);
                    continue;
                }
            } {
                println!(
                    "Auto: routed to {} ({}), pinned for this chat",
                    turn.decision.chosen_agent, turn.decision.strategy
                );
                turn_agent = Some(turn.decision.chosen_agent);
            }
            // Stream the turn live (same renderer as single-shot mode); the
            // answer has already been printed delta-by-delta, so only the
            // token line follows.
            match agent_stream::stream_agent_turn(
                &agents,
                session_id.clone(),
                &input,
                &input_channel,
                user_id,
                turn_agent.as_deref(),
                cli_run_bindings(
                    &generation,
                    &session_id,
                    runtime.approvals().session_grants(&session_id),
                    (assume_yes || full_access).then(|| std::sync::Arc::clone(runtime.store())),
                    // The REPL keeps the swarm dial as its run-scoped policy
                    // (its interactive behavior); the session dial still
                    // governs gateway-driven runs.
                    Some(generation.config.swarm.default_approval_policy),
                ),
                agent_stream::RunLabel::Repl,
            )
            .await
            {
                Ok((_selected, response)) => {
                    if let Some(tokens) = response.tokens_used {
                        println!("[{} tokens]", tokens);
                    }
                }
                Err(e) => {
                    error!(error = %e, "Agent error");
                    println!("Error: {}", e);
                }
            }
        }

        // Persist this session's new history entries on the way out.
        // Append-only: a concurrent REPL's entries are never clobbered, and
        // consecutive duplicates collapse on the next load. Best-effort — a
        // read-only config dir must not fail the exit path.
        if let Some(ed) = editor.as_mut() {
            if let Err(e) = ed.append_history(&history_path) {
                tracing::warn!(
                    error = %e,
                    path = %history_path.display(),
                    "Failed to append REPL history"
                );
            }
        }
    } else {
        // No message and not interactive: this is a usage error. Print to stderr
        // and return Err so scripts/agents detect the non-zero exit (the prior
        // version printed "Error:" to stdout and exited 0).
        anyhow::bail!(
            "must provide --message or --interactive; use `oxagent agent --help` for usage"
        );
    }

    Ok(())
}

/// Enable Full Access on a session (`oxagent agent --full-access`): ensure the
/// session row exists, then stamp the two per-session overrides through the
/// same runtime services the gateway PATCH routes and the desktop toggle call
/// — `oxagent.approval_policy` = `unattended`, `oxagent.sandbox_mode` =
/// `full-access`. No third write path. Returns the stderr banner, which
/// documents the grant and the exact clear commands (the overrides are
/// session-scoped and sticky: a later plain `oxagent agent --session <id>`
/// inherits Full Access until cleared).
pub(crate) async fn enable_full_access(
    runtime: &runtime::OxAgentRuntime,
    session_id: &str,
    channel: &str,
) -> anyhow::Result<String> {
    let session_id = session_id.to_string();
    if runtime.sessions().metadata(&session_id).await.is_none() {
        runtime
            .sessions()
            .create(
                &runtime::memory::SessionId::from(session_id.clone()),
                None,
                channel,
            )
            .await?;
    }
    runtime
        .sessions()
        .set_approval_policy(&session_id, Some("unattended"))
        .await?;
    runtime
        .sessions()
        .set_sandbox_mode(&session_id, Some("full-access"))
        .await?;
    Ok(full_access_banner(&session_id))
}

/// The one-time stderr banner `--full-access` prints at enable time: what the
/// mode grants, which session it is active for, the exact clear command, and
/// an honest note that the overrides stick to the session.
fn full_access_banner(session_id: &str) -> String {
    format!(
        "⚠ Full Access: commands run unsandboxed on this host with your \
         credentials; writes and plans run without approval. Active for session \
         {session_id} — clear with: oxagent sessions approval-policy {session_id} \
         default && oxagent sessions sandbox {session_id} default (overrides \
         persist on the session; a later plain `oxagent agent --session \
         {session_id}` inherits Full Access)"
    )
}

pub(crate) fn cli_run_bindings(
    generation: &runtime::RuntimeGeneration,
    session_id: &str,
    approved_command_prefixes: Vec<String>,
    // `oxagent agent -y`: the flag promises unattended runs, so broker-mediated
    // approvals (shell/file gates) auto-approve instead of parking the run on
    // a pending row nothing in a headless script will flip (e2e audit F10).
    // Each approval is still persisted, resolved_by "cli --yes".
    auto_approve: Option<std::sync::Arc<runtime::memory::Store>>,
    // The run-scoped approval dial that governs the tool gates (the bindings'
    // override). Distinct from the swarm default below, which only governs the
    // children's context: a headless driver passes its forced `Unattended`
    // because nothing is there to answer an approval floater, and the REPL
    // passes the swarm default to keep its interactive behavior.
    approval_policy_override: Option<config::ApprovalPolicy>,
) -> runtime::agent::RunBindings {
    let mut worker_profiles = generation
        .config
        .multi_agent
        .agents
        .iter()
        .filter(|(_, profile)| profile.role == runtime::llm_providers::AgentRole::Small)
        .map(|(name, _)| name.clone())
        .collect::<Vec<_>>();
    worker_profiles.sort();
    let worker_count = generation
        .config
        .swarm
        .default_workers
        .clamp(2, generation.config.swarm.max_workers) as usize;
    // The swarm knob governs the children's context, mirroring the gateway
    // swarm route; it is not the tool gate's dial (that is the parameter).
    let child_approval_policy = generation.config.swarm.default_approval_policy;
    let approval_policy_str = match child_approval_policy {
        config::ApprovalPolicy::Prompt => "prompt",
        config::ApprovalPolicy::Workspace => "workspace",
        config::ApprovalPolicy::Unattended => "unattended",
    };
    let cli_cancel = CancellationToken::new();
    let swarm = generation.swarm.for_run(shared::swarm::SwarmRunContext {
        child_channel: true,
        swarm_run_id: Uuid::new_v4().to_string(),
        worker_count,
        approval_policy: approval_policy_str.to_string(),
        worker_profiles,
        parent_session_id: session_id.to_string(),
        started_at: Utc::now(),
        child_sandbox_mode: None,
        apply_policy: "agent".to_string(),
        cancel_token: Some(cli_cancel.clone()),
        worker_reasoning: Default::default(),
        direct_writes: false,
        full_access_children: false,
        // The CLI run's own posture reaches its children, never more.
        parent_network: generation.config.security.network_policy,
        parent_max_turns: None,
    });
    runtime::agent::RunBindings {
        run_id: Uuid::new_v4().to_string(),
        generation_id: generation.id,
        cancellation: cli_cancel,
        // The CLI's embedded runs aren't registered with the supervisor, so
        // there's no operator pause surface for them (the desktop Command
        // Center owns pause).
        pause: None,
        approval_broker: auto_approve.map(|store| {
            std::sync::Arc::new(runtime::approvals::AutoApproveBroker::new(store))
                as std::sync::Arc<dyn runtime::tools::ToolApprovalBroker>
        }),
        swarm,
        consult: generation.consult.clone(),
        router_probe: generation.router_probe.clone(),
        benchmark: generation.benchmark.clone(),
        benchmark_control: generation.benchmark_control.clone(),
        wave_channel: None,
        approved_command_prefixes,
        approval_policy_override,
        sandbox_read_only: false,
    }
}
