use super::*;
use crate::cli_util::{absolute_project_path, print_json_or, read_json};

mod actions;
mod arms;
mod local;
mod route;
mod stop;

pub(crate) use actions::SessionsAction;
pub(crate) use route::SessionRoute;

/// Compose the gateway path for a per-session endpoint.
fn sessions_endpoint(session: &str, endpoint: &str) -> String {
    if endpoint.is_empty() {
        format!("/api/v1/sessions/{session}")
    } else {
        format!("/api/v1/sessions/{session}/{endpoint}")
    }
}

/// Auto mode: POST the message, print the engine's decision immediately
/// (the call returns 202), then poll the snapshot until the turn completes.
/// The gateway classifies the message, picks a brain, and runs the turn.
async fn run_auto_turn(
    config: &config::Config,
    config_path: &Path,
    session: &str,
    message: &str,
    agent: Option<&str>,
) -> anyhow::Result<()> {
    // Auto mode routes through the gateway: the engine classifies the
    // message, picks a brain, and runs the turn. The POST returns 202
    // + the decision immediately; we print the decision, then poll the
    // snapshot until the turn completes and print the final content.
    if !crate::gateway_client::gateway_reachable(config).await {
        anyhow::bail!(
            "Auto mode requires a running gateway. Start one with \
             `oxagent gateway start`, then re-run this command."
        );
    }
    let mut body = serde_json::json!({ "message": message });
    if let Some(agent) = agent {
        body["agent"] = serde_json::json!(agent);
    }
    let response = crate::gateway_client::gateway_json(
        config,
        Some(config_path),
        reqwest::Method::POST,
        &format!("api/v1/sessions/{session}/router"),
        Some(body),
        None,
    )
    .await?;
    let run_id = response
        .get("router_run_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("gateway did not return a router_run_id: {response}"))?;
    // Print the routing decision up front — transparency is the point.
    if let Some(decision) = response.get("decision") {
        let chosen = decision
            .get("chosen_agent")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let role = decision
            .get("chosen_role")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let strategy = decision
            .get("strategy")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let confidence = decision
            .get("confidence")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let rationale = decision
            .get("rationale")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        println!(
            "→ {chosen} ({role} brain) · {strategy} · {conf:.0}% — {rationale}",
            conf = confidence * 100.0
        );
    }
    // Poll the snapshot until terminal, then print the chosen brain's
    // final content. Bounded — a stuck turn should not hang the CLI.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(600);
    loop {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let snapshot = crate::gateway_client::gateway_json(
            config,
            Some(config_path),
            reqwest::Method::GET,
            &format!("api/v1/sessions/{session}/router/runs/{run_id}"),
            None,
            None,
        )
        .await?;
        let status = snapshot
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if status == "completed" || status == "failed" || status == "cancelled" {
            if let Some(err) = snapshot.pointer("/result/error").and_then(|v| v.as_str()) {
                eprintln!("Auto run {status}: {err}");
            }
            if let Some(content) = snapshot.pointer("/result/content").and_then(|v| v.as_str()) {
                println!("{content}");
            } else if status != "completed" {
                println!("Auto run ended: {status}");
            }
            break;
        }
        if std::time::Instant::now() > deadline {
            anyhow::bail!("Auto run did not finish within 600s");
        }
    }

    Ok(())
}

/// Session schedules: at most one of enable / disable / delete per call,
/// then apply it (or read the current schedule) through the sessions
/// endpoint.
async fn run_schedule_action(
    config: &config::Config,
    config_path: &Path,
    action: SessionsAction,
) -> anyhow::Result<()> {
    let SessionsAction::Schedules {
        session,
        enable,
        disable,
        delete,
        base_url,
        json,
    } = action
    else {
        unreachable!("run_schedule_action dispatches the Schedules variant only")
    };
    let mutations = [enable.is_some(), disable.is_some(), delete.is_some()]
        .into_iter()
        .filter(|flag| *flag)
        .count();
    if mutations > 1 {
        anyhow::bail!(
            "sessions schedules accepts at most one of --enable/--disable/--delete per call"
        );
    }
    let base_url_clone = base_url.clone();
    let action_line = if let Some(schedule_id) = enable {
        gateway_json(
            config,
            Some(config_path),
            reqwest::Method::PATCH,
            &sessions_endpoint(&session, &format!("schedules/{schedule_id}")),
            Some(serde_json::json!({ "enabled": true })),
            base_url_clone,
        )
        .await?;
        Some(format!("Enabled schedule {schedule_id}."))
    } else if let Some(schedule_id) = disable {
        gateway_json(
            config,
            Some(config_path),
            reqwest::Method::PATCH,
            &sessions_endpoint(&session, &format!("schedules/{schedule_id}")),
            Some(serde_json::json!({ "enabled": false })),
            base_url_clone,
        )
        .await?;
        Some(format!("Disabled schedule {schedule_id}."))
    } else if let Some(schedule_id) = delete {
        gateway_json(
            config,
            Some(config_path),
            reqwest::Method::DELETE,
            &sessions_endpoint(&session, &format!("schedules/{schedule_id}")),
            None,
            base_url_clone,
        )
        .await?;
        Some(format!("Deleted schedule {schedule_id}."))
    } else {
        None
    };
    read_json(
        config,
        Some(config_path),
        reqwest::Method::GET,
        sessions_endpoint(&session, "schedules"),
        None,
        base_url,
        json,
        |value| {
            println!("{}", action_line.unwrap_or_default());
            print_session_schedules(&session, value);
        },
    )
    .await?;

    Ok(())
}

/// Search a session's transcript: query, limit, and the rendered matches,
/// or the machine-readable form under `json`.
async fn run_session_search(
    config: &config::Config,
    config_path: &Path,
    memory: &runtime::memory::Memory,
    memory_path: PathBuf,
    action: SessionsAction,
) -> anyhow::Result<()> {
    let SessionsAction::Search {
        query,
        limit,
        base_url,
        json,
    } = action
    else {
        unreachable!("run_session_search dispatches the Search variant only")
    };
    if let Some(base_url) = base_url {
        // Gateway-backed: the running gateway's FTS5 index (the same
        // surface the desktop sidebar search uses) — the remote
        // sibling of the local read below. The query rides in the
        // query-string builder so spaces/unicode never corrupt the
        // path; the absolute URL short-circuits api_url's prefixing.
        let mut url = reqwest::Url::parse(&format!(
            "{}/api/v1/sessions/search",
            base_url.trim_end_matches('/')
        ))?;
        url.query_pairs_mut()
            .append_pair("q", &query)
            .append_pair("limit", &limit.to_string());
        let value = gateway_json(
            config,
            Some(config_path),
            reqwest::Method::GET,
            url.as_str(),
            None,
            None,
        )
        .await?;
        print_json_or(&value, json, |value| {
            print_gateway_message_search_hits(&query, value)
        })?;
    } else {
        let hits = memory.search_messages(&query, limit).await;
        if json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "memory_path": memory_path.display().to_string(),
                    "query": query,
                    "hits": hits,
                    "count": hits.len(),
                }))?
            );
        } else {
            print_message_search_hits(&memory_path, &query, &hits);
        }
    }

    Ok(())
}

/// A session's system prompt: read it, or set it to the supplied text.
async fn run_system_prompt_action(
    config: &config::Config,
    config_path: &Path,
    action: SessionsAction,
) -> anyhow::Result<()> {
    let SessionsAction::SystemPrompt {
        session,
        text,
        clear,
        base_url,
        json,
    } = action
    else {
        unreachable!("run_system_prompt_action dispatches the SystemPrompt variant only")
    };
    let value = if clear {
        gateway_json(
            config,
            Some(config_path),
            reqwest::Method::PATCH,
            &sessions_endpoint(&session, "system-prompt"),
            Some(serde_json::json!({ "system_prompt": null })),
            base_url,
        )
        .await?
    } else {
        match text.as_deref() {
            None => {
                gateway_json(
                    config,
                    Some(config_path),
                    reqwest::Method::GET,
                    &sessions_endpoint(&session, "system-prompt"),
                    None,
                    base_url,
                )
                .await?
            }
            Some(prompt) => {
                gateway_json(
                    config,
                    Some(config_path),
                    reqwest::Method::PATCH,
                    &sessions_endpoint(&session, "system-prompt"),
                    Some(serde_json::json!({ "system_prompt": prompt })),
                    base_url,
                )
                .await?
            }
        }
    };
    print_json_or(&value, json, |value| {
        print_session_system_prompt(&session, clear, text.as_deref(), value)
    })?;

    Ok(())
}

/// The session's pinned workspace: read it, point it somewhere else, or
/// clear it.
async fn run_workspace_action(
    config: &config::Config,
    runtime: &runtime::OxAgentRuntime,
    action: SessionsAction,
) -> anyhow::Result<()> {
    let SessionsAction::Workspace {
        session,
        path,
        clear,
        base_url: _,
        json,
    } = action
    else {
        unreachable!("run_workspace_action dispatches the Workspace variant only")
    };
    if clear && path.is_some() {
        anyhow::bail!("--path and --clear cannot be used together");
    }
    if !clear && path.is_none() {
        anyhow::bail!("provide --path <path> or --clear");
    }

    let project_root = if clear {
        None
    } else {
        Some(absolute_project_path(path.ok_or_else(|| {
            anyhow::anyhow!("validated path is present")
        })?)?)
    };
    let update = runtime
        .sessions()
        .set_project(&session, project_root.as_deref())
        .await?;
    if !update.updated {
        anyhow::bail!(
            "Session '{}' was not found in {}",
            session,
            config.resolved_memory_path().display()
        );
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "session_id": session,
                "project_root": update.current,
                "previous_project_root": update.previous,
                "updated": true,
            }))?
        );
    } else if let Some(project_root) = update.current.as_deref() {
        println!("Session {session} workspace set to {project_root}");
    } else {
        println!("Session {session} workspace cleared; using default workspace");
    }

    Ok(())
}

pub(crate) async fn command_sessions(
    config_path: Option<PathBuf>,
    action: SessionsAction,
    assume_yes: bool,
) -> anyhow::Result<()> {
    let config_manager = ConfigManager::new(config_path).await?;
    let config = config_manager.get().await.clone();
    let config_path = config_manager.path();
    let action = match action {
        SessionsAction::Stop {
            session,
            base_url,
            json,
        } => {
            let encoded = stop::encode_session_id(&session)?;
            let route = SessionRoute::new(&config, config_path, &encoded, base_url);
            return stop::stop(&route, &session, json).await;
        }
        SessionsAction::Delete { session, json } => {
            return stop::delete(&config, config_path, &session, assume_yes, json).await;
        }
        action => action,
    };
    let memory_path = config.resolved_memory_path();
    let memory = runtime::open_store(&config).await?;
    let runtime =
        runtime::RuntimeBuilder::from_config_and_store(config.clone(), Arc::clone(&memory))
            .build()
            .await?;

    match action {
        SessionsAction::List {
            limit,
            archived,
            active,
            search,
            json,
        } => {
            local::list(&memory, &memory_path, limit, archived, active, search, json).await?;
        }
        SessionsAction::Guidance {
            session,
            base_url,
            json,
        } => {
            arms::guidance(&config, config_path, session, base_url, json).await?;
        }
        SessionsAction::Tasks {
            session,
            add,
            base_url,
            json,
        } => {
            arms::tasks(&config, config_path, session, add, base_url, json).await?;
        }
        SessionsAction::Work { session, base_url } => {
            arms::work(&config, config_path, session, base_url).await?;
        }
        SessionsAction::Briefing {
            session,
            base_url,
            json,
        } => {
            arms::briefing(&config, config_path, session, base_url, json).await?;
        }
        SessionsAction::Show {
            session,
            last,
            json,
        } => {
            local::show(&memory, &memory_path, session, last, json).await?;
        }
        SessionsAction::Create {
            session_id,
            title,
            json,
        } => {
            local::create(&runtime, session_id, title, json).await?;
        }
        SessionsAction::Message { session, message } => {
            local::message(&memory, &memory_path, session, message).await?;
        }
        SessionsAction::Swarm {
            session,
            goal,
            agent,
            workers,
            approval,
        } => {
            arms::swarm(
                &config,
                config_path,
                session,
                goal,
                agent,
                workers,
                approval,
            )
            .await?;
        }
        SessionsAction::Auto {
            session,
            message,
            agent,
        } => {
            run_auto_turn(&config, config_path, &session, &message, agent.as_deref()).await?;
        }
        SessionsAction::RouterRuns {
            session,
            base_url,
            json,
        } => {
            arms::router_runs(&config, config_path, session, base_url, json).await?;
        }
        SessionsAction::Stop { .. } | SessionsAction::Delete { .. } => {
            unreachable!("gateway lifecycle actions are handled before opening the store")
        }
        SessionsAction::Rename {
            session,
            title,
            json,
        } => {
            local::rename(&memory_path, &runtime, session, title, json).await?;
        }
        SessionsAction::Archive { session, json } => {
            local::archive(&memory_path, &runtime, session, json).await?;
        }
        SessionsAction::Unarchive { session, json } => {
            local::unarchive(&memory_path, &runtime, session, json).await?;
        }
        SessionsAction::Fork { session, json } => {
            local::fork(&runtime, session, json).await?;
        }
        SessionsAction::GitBootstrap { session } => {
            arms::git_bootstrap(&runtime, session).await?;
        }
        SessionsAction::Oxloop {
            session,
            limit,
            base_url,
            json,
        } => {
            arms::oxloop(&config, config_path, session, limit, base_url, json).await?;
        }
        SessionsAction::Checkpoints { session, base_url } => {
            arms::checkpoints(&config, config_path, session, base_url).await?;
        }
        SessionsAction::CheckpointRestore {
            session,
            hash,
            base_url,
        } => {
            arms::checkpoint_restore(&config, config_path, session, hash, base_url).await?;
        }
        SessionsAction::Stats {
            session,
            base_url,
            json,
        } => {
            arms::stats(&config, config_path, session, base_url, json).await?;
        }
        SessionsAction::Inspect { session, json } => {
            arms::inspect(&config, session, json).await?;
        }
        SessionsAction::Consults {
            session,
            base_url,
            json,
        } => {
            arms::consults(&config, config_path, session, base_url, json).await?;
        }
        SessionsAction::Subagents {
            session,
            base_url,
            json,
        } => {
            arms::session_subagents(&config, config_path, session, base_url, json).await?;
        }
        SessionsAction::SwarmUptake {
            session,
            base_url,
            json,
        } => {
            arms::swarm_uptake(&config, config_path, session, base_url, json).await?;
        }
        SessionsAction::Schedules { .. } => {
            run_schedule_action(&config, config_path, action).await?;
        }
        SessionsAction::Inbox {
            session,
            dismiss,
            base_url,
            json,
        } => {
            arms::inbox(&config, config_path, session, dismiss, base_url, json).await?;
        }
        SessionsAction::Feedback {
            session,
            base_url,
            json,
        } => {
            arms::feedback(&config, config_path, session, base_url, json).await?;
        }
        SessionsAction::Export {
            session,
            output,
            format,
            base_url,
        } => {
            arms::export(&config, config_path, session, output, format, base_url).await?;
        }
        SessionsAction::Status {
            session,
            base_url,
            json,
        } => {
            arms::status(&config, config_path, session, base_url, json).await?;
        }
        SessionsAction::Compact {
            session,
            base_url,
            json,
        } => {
            arms::compact(&config, config_path, session, base_url, json).await?;
        }
        SessionsAction::Approvals {
            session,
            base_url,
            json,
        } => {
            arms::approvals(&config, config_path, session, base_url, json).await?;
        }
        SessionsAction::Undo {
            session,
            base_url,
            json,
        } => {
            arms::undo(&config, config_path, session, base_url, json).await?;
        }
        SessionsAction::Diff {
            session,
            base_url,
            json,
        } => {
            arms::diff(&config, config_path, session, base_url, json).await?;
        }
        SessionsAction::Clear {
            session,
            base_url,
            json,
        } => {
            arms::clear(&config, config_path, session, base_url, json).await?;
        }
        SessionsAction::Init {
            session,
            base_url,
            json,
        } => {
            arms::init(&config, config_path, session, base_url, json).await?;
        }
        SessionsAction::Model {
            session,
            name,
            base_url,
            json,
        } => {
            arms::model(
                &config,
                config_path,
                &config_manager,
                session,
                name,
                base_url,
                json,
            )
            .await?;
        }
        SessionsAction::Goal {
            session,
            text,
            pause,
            resume,
            complete,
            note,
            verify,
            budget,
            clear,
            base_url,
            json,
        } => {
            arms::goal(
                &config,
                config_path,
                &config_manager,
                session,
                text,
                pause,
                resume,
                complete,
                note,
                verify,
                budget,
                clear,
                base_url,
                json,
            )
            .await?;
        }
        SessionsAction::Plan {
            session,
            state: desired,
            base_url,
            json,
        } => {
            arms::plan(
                &config,
                config_path,
                &config_manager,
                session,
                desired,
                base_url,
                json,
            )
            .await?;
        }
        SessionsAction::SwarmTools {
            session,
            state: desired,
            base_url,
            json,
        } => {
            arms::swarm_tools(
                &config,
                config_path,
                &config_manager,
                session,
                desired,
                base_url,
                json,
            )
            .await?;
        }
        SessionsAction::DomainTools {
            session,
            tools,
            base_url,
            json,
        } => {
            arms::domain_tools(
                &config,
                config_path,
                &config_manager,
                session,
                tools,
                base_url,
                json,
            )
            .await?;
        }
        SessionsAction::GrugRoster {
            session,
            directives,
            base_url,
            json,
        } => {
            arms::grug_roster(
                &config,
                config_path,
                &config_manager,
                session,
                directives,
                base_url,
                json,
            )
            .await?;
        }
        SessionsAction::SwarmBoard {
            session,
            base_url,
            json,
        } => {
            arms::swarm_board(
                &config,
                config_path,
                &config_manager,
                session,
                base_url,
                json,
            )
            .await?;
        }
        SessionsAction::Temperature {
            session,
            value,
            base_url,
            json,
        } => {
            arms::temperature(
                &config,
                config_path,
                &config_manager,
                session,
                value,
                base_url,
                json,
            )
            .await?;
        }
        SessionsAction::ApprovalPolicy {
            session,
            policy,
            base_url,
            json,
        } => {
            arms::approval_policy(
                &config,
                config_path,
                &config_manager,
                session,
                policy,
                base_url,
                json,
            )
            .await?;
        }
        SessionsAction::Sandbox {
            session,
            mode,
            base_url,
            json,
        } => {
            arms::sandbox(
                &config,
                config_path,
                &config_manager,
                session,
                mode,
                base_url,
                json,
            )
            .await?;
        }
        SessionsAction::RecoveryProfile {
            session,
            profile,
            base_url,
            json,
        } => {
            arms::recovery_profile(
                &config,
                config_path,
                &config_manager,
                session,
                profile,
                base_url,
                json,
            )
            .await?;
        }
        SessionsAction::MaxHistoryWindow {
            session,
            window,
            base_url,
            json,
        } => {
            arms::max_history_window(
                &config,
                config_path,
                &config_manager,
                session,
                window,
                base_url,
                json,
            )
            .await?;
        }
        SessionsAction::Memory { session, base_url } => {
            arms::memory(&config, config_path, session, base_url).await?;
        }
        SessionsAction::MemoryClear { session, base_url } => {
            arms::memory_clear(&config, config_path, session, base_url).await?;
        }
        SessionsAction::Receipt {
            session,
            run_id,
            format,
        } => {
            local::receipt(&config, &runtime, session, run_id, format).await?;
        }
        SessionsAction::Approval {
            session,
            approval_id,
            deny,
            approve_prefix,
            base_url: _,
        } => {
            local::approval(&runtime, session, approval_id, deny, approve_prefix).await?;
        }
        SessionsAction::Handoff {
            session,
            agent,
            base_url: _,
        } => {
            local::handoff(&config, session, agent).await?;
        }
        SessionsAction::Search { .. } => {
            run_session_search(
                &config,
                config_path,
                &memory,
                config.resolved_memory_path(),
                action,
            )
            .await?;
        }
        SessionsAction::SystemPrompt { .. } => {
            run_system_prompt_action(&config, config_path, action).await?;
        }
        SessionsAction::Workspace { .. } => {
            run_workspace_action(&config, &runtime, action).await?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::sessions_endpoint;

    #[test]
    fn composes_plain_nested_and_query_endpoints() {
        assert_eq!(
            sessions_endpoint("abc-123", "guidance"),
            "/api/v1/sessions/abc-123/guidance"
        );
        // Nested ids and query strings pass through the suffix verbatim.
        assert_eq!(
            sessions_endpoint("abc-123", &format!("schedules/{}", "sch_42")),
            "/api/v1/sessions/abc-123/schedules/sch_42"
        );
        assert_eq!(
            sessions_endpoint("abc-123", &format!("oxloop?limit={}", 5usize)),
            "/api/v1/sessions/abc-123/oxloop?limit=5"
        );
    }
}
