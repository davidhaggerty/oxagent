//! The sessions arms that read or write a session directly — the
//! store and the runtime, with no gateway round-trip. Each fn is the
//! moved arm body verbatim under the dispatcher's local bindings,
//! passed as parameters.

use super::*;

pub(super) async fn list(
    memory: &runtime::memory::Memory,
    memory_path: &Path,
    limit: usize,
    archived: bool,
    active: bool,
    search: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let mut sessions = Vec::new();
    for session_id in memory.sessions().await {
        sessions.push(build_session_overview(memory, &session_id).await);
    }
    sort_session_overviews(&mut sessions);
    filter_session_overviews(&mut sessions, archived, active);
    if let Some(term) = search.as_deref().filter(|term| !term.trim().is_empty()) {
        filter_session_overviews_by_title(&mut sessions, term);
    }

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "memory_path": memory_path.display().to_string(),
                "sessions": sessions,
                "total": sessions.len(),
            }))?
        );
    } else {
        print_session_list(memory_path, &sessions, limit);
    }
    Ok(())
}

pub(super) async fn show(
    memory: &runtime::memory::Memory,
    memory_path: &Path,
    session: String,
    last: usize,
    json: bool,
) -> anyhow::Result<()> {
    if !memory.session_exists(&session).await {
        anyhow::bail!(
            "Session '{}' was not found in {}",
            session,
            memory_path.display()
        );
    }

    let overview = build_session_overview(memory, &session).await;
    if json {
        let history = memory.get_history(&session).await;
        let recent = recent_messages(&history, last)
            .into_iter()
            .cloned()
            .collect::<Vec<_>>();
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "memory_path": memory_path.display().to_string(),
                "session": overview,
                "work": memory.get_work_state(&session).await,
                "recent_messages": recent,
            }))?
        );
    } else {
        print_session_detail(memory, &session, &overview, last).await;
    }
    Ok(())
}

pub(super) async fn create(
    runtime: &runtime::OxAgentRuntime,
    session_id: Option<String>,
    title: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let session_id = session_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    runtime.sessions().create(&session_id, title, "cli").await?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "session_id": session_id,
                "created": true,
            }))?
        );
    } else {
        println!("created session {session_id}");
    }
    Ok(())
}

pub(super) async fn message(
    memory: &runtime::memory::Memory,
    memory_path: &Path,
    session: String,
    message: String,
) -> anyhow::Result<()> {
    if !memory.session_exists(&session).await {
        anyhow::bail!(
            "Session '{}' was not found in {}",
            session,
            memory_path.display()
        );
    }
    memory
        .append_message(
            &session,
            Message {
                reasoning_ms: None,
                id: None,
                role: MessageRole::User,
                content: message,
                timestamp: chrono::Utc::now(),
                tool_calls: None,
                tool_results: None,
                attachments: Vec::new(),
                tool_call_id: None,
                reasoning_content: None,
                model: None,
                held: false,
                origin: None,
            },
        )
        .await;
    println!("messaged session {session}");
    Ok(())
}

pub(super) async fn delete(config: &config::Config, session: &str) -> anyhow::Result<()> {
    let memory = runtime::open_store(config).await?;
    let runtime =
        runtime::RuntimeBuilder::from_config_and_store(config.clone(), Arc::clone(&memory))
            .build()
            .await?;
    runtime::spool::remove_session_spool(&runtime, session).await;
    runtime::canvas::remove_session_canvas(&runtime, session).await;
    memory.delete_session(&session.to_string()).await?;
    Ok(())
}

pub(super) async fn rename(
    memory_path: &Path,
    runtime: &runtime::OxAgentRuntime,
    session: String,
    title: String,
    json: bool,
) -> anyhow::Result<()> {
    if !runtime.sessions().rename(&session, &title).await? {
        anyhow::bail!(
            "Session '{}' was not found in {}",
            session,
            memory_path.display()
        );
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "session": session,
                "title": title,
                "renamed": true,
            }))?
        );
    } else {
        println!("renamed session {session}");
    }
    Ok(())
}

pub(super) async fn archive(
    memory_path: &Path,
    runtime: &runtime::OxAgentRuntime,
    session: String,
    json: bool,
) -> anyhow::Result<()> {
    if !runtime.sessions().archive(&session).await? {
        anyhow::bail!(
            "Session '{}' was not found in {}",
            session,
            memory_path.display()
        );
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "session": session,
                "archived": true,
            }))?
        );
    } else {
        println!("archived session {session}");
    }
    Ok(())
}

pub(super) async fn unarchive(
    memory_path: &Path,
    runtime: &runtime::OxAgentRuntime,
    session: String,
    json: bool,
) -> anyhow::Result<()> {
    if !runtime.sessions().unarchive(&session).await? {
        anyhow::bail!(
            "Session '{}' was not found in {}",
            session,
            memory_path.display()
        );
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "session": session,
                "archived": false,
            }))?
        );
    } else {
        println!("unarchived session {session}");
    }
    Ok(())
}

pub(super) async fn fork(
    runtime: &runtime::OxAgentRuntime,
    session: String,
    json: bool,
) -> anyhow::Result<()> {
    let forked = runtime.sessions().fork(&session).await?;
    if json {
        // The REST fork response, verbatim: the serializable
        // ForkSession (id, title, counts, lineage).
        println!("{}", serde_json::to_string_pretty(&forked)?);
    } else {
        // The desktop toast's citation, verbatim shape: the source thread
        // by its fork-time title, omitted when the source was untitled.
        let lineage = forked
            .forked_from_title
            .as_deref()
            .map(|source| format!(" from \"{source}\""))
            .unwrap_or_default();
        println!(
            "forked session {} -> {} (\"{}\"{lineage}, {} message(s) copied, {} trimmed)",
            session,
            forked.session_id,
            forked.title,
            forked.messages_copied,
            forked.messages_trimmed
        );
    }
    Ok(())
}

pub(super) async fn receipt(
    config: &config::Config,
    runtime: &runtime::OxAgentRuntime,
    session: String,
    run_id: String,
    format: String,
) -> anyhow::Result<()> {
    let memory_path = config.resolved_memory_path();
    let receipt = runtime
        .receipts()
        .ensure_oxloop(&session, &run_id)
        .await?
        .ok_or_else(|| {
            anyhow::anyhow!(
                "Run '{run_id}' (session '{session}') has no receipt in {}",
                memory_path.display()
            )
        })?;
    match format.as_str() {
        "json" => println!("{}", serde_json::to_string_pretty(&receipt)?),
        "markdown" | "md" => println!("{}", receipt.render_markdown()),
        other => {
            anyhow::bail!("Unsupported receipt format '{other}'. Use json or markdown.")
        }
    }
    Ok(())
}

pub(super) async fn approval(
    runtime: &runtime::OxAgentRuntime,
    session: String,
    approval_id: String,
    deny: bool,
    approve_prefix: Option<String>,
) -> anyhow::Result<()> {
    if deny && approve_prefix.is_some() {
        anyhow::bail!("--approve-prefix can only be used when approving");
    }
    let approved = !deny;
    // In-process: write the approval row directly. The agent loop
    // (wherever it runs — this process, the gateway, or another) polls
    // the row, so a resolution from the CLI wakes it without an HTTP
    // round trip. `base_url` is kept on the arg for compatibility but
    // no longer routes through the gateway.
    let resolved = runtime
        .approvals()
        .resolve(
            &session,
            &approval_id,
            approved,
            Some("cli".to_string()),
            approve_prefix,
            None,
        )
        .await?;
    let Some(resolved) = resolved else {
        anyhow::bail!(
        "Approval '{approval_id}' (session '{session}') is not pending — already resolved or unknown"
    );
    };
    println!(
        "{} approval {} ({})",
        if approved { "Approved" } else { "Denied" },
        resolved.id,
        serde_json::to_value(resolved.status)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| "unknown".to_string())
    );
    Ok(())
}

pub(super) async fn handoff(
    config: &config::Config,
    session: String,
    agent: String,
) -> anyhow::Result<()> {
    // Resolve agent shorthand to a canonical profile id the same way
    // the gateway does — against the configured provider profiles —
    // then write the selected-agent metadata row in-process. The pool
    // owns a separate memory view (it only needs the store for health
    // checks, not for `resolve_name`, which is pure config matching);
    // the write goes through this command's own store so the change
    // lands exactly once.
    let agent = agent.trim();
    if agent.is_empty() || agent == runtime::agent::AUTO_AGENT_ID {
        anyhow::bail!("handoff requires an explicit target agent");
    }
    let runtime = runtime::RuntimeBuilder::new(config.clone())
        .await?
        .build()
        .await?;
    let canonical = runtime
        .generation()
        .agents
        .resolve_name(Some(agent))?
        .ok_or_else(|| anyhow::anyhow!("handoff requires an explicit target agent"))?;
    let update = runtime
        .sessions()
        .set_agent(&session, Some(&canonical))
        .await?;
    if !update.updated {
        anyhow::bail!(
            "Session '{}' was not found in {}",
            session,
            config.resolved_memory_path().display()
        );
    }
    println!(
        "Session {} handed off: {} -> {}",
        session,
        update.previous.as_deref().unwrap_or("none"),
        canonical
    );
    Ok(())
}
