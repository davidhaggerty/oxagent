//! Parameterized handlers for the session-override arms of
//! `command_sessions`: model, goal, plan, swarm tools/board, and the
//! five per-session setting overrides. Each fn is the moved arm body
//! verbatim under the dispatcher's local bindings, passed as parameters:
//! `&config` -> `config` (param is already a reference) and
//! `&config_manager` -> `config_manager`.

use super::*;

pub(crate) async fn model(
    config: &config::Config,
    config_path: &Path,
    _config_manager: &ConfigManager,
    session: String,
    name: Option<String>,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    // Bare → list (GET); `default` / `<name>` → PATCH.
    let value = match name.as_deref() {
        None => route.call(reqwest::Method::GET, "agent", None).await?,
        Some(name) => {
            // `default` clears the override (PATCH with agent = null);
            // any other value pins it.
            let body = if name == "default" {
                serde_json::json!({ "agent": null })
            } else {
                serde_json::json!({ "agent": name })
            };
            route
                .call(reqwest::Method::PATCH, "agent", Some(body))
                .await?
        }
    };
    print_json_or(&value, json, |value| {
        print_session_model(&session, name.as_deref(), value)
    })?;
    Ok(())
}

#[allow(clippy::too_many_arguments)] // the standard config/config_path/config_manager head + the goal arms
pub(crate) async fn goal(
    config: &config::Config,
    config_path: &Path,
    _config_manager: &ConfigManager,
    session: String,
    text: Option<String>,
    pause: bool,
    resume: bool,
    complete: bool,
    note: Option<String>,
    verify: bool,
    budget: Option<i64>,
    clear: bool,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    // Bare read: the full goal status view (row + verification + events).
    if text.is_none() && !pause && !resume && !complete && !verify && budget.is_none() && !clear {
        let value = route.call(reqwest::Method::GET, "goal", None).await?;
        print_json_or(&value, json, |value| print_session_goal(&session, value))?;
        return Ok(());
    }
    // Lifecycle verbs reduce through the goal PATCH/DELETE routes — the same
    // service the `/goal` slash command and the desktop chip drive.
    let (method, endpoint, body) = if clear {
        (reqwest::Method::DELETE, "goal", None)
    } else if pause {
        (
            reqwest::Method::PATCH,
            "goal",
            Some(serde_json::json!({ "status": "paused" })),
        )
    } else if resume {
        (
            reqwest::Method::PATCH,
            "goal",
            Some(serde_json::json!({ "status": "active" })),
        )
    } else if complete {
        (
            reqwest::Method::PATCH,
            "goal",
            Some(serde_json::json!({ "status": "complete", "note": note })),
        )
    } else if verify {
        (
            reqwest::Method::POST,
            "goal/verify",
            Some(serde_json::json!({})),
        )
    } else if let Some(budget) = budget {
        (
            reqwest::Method::PATCH,
            "goal",
            Some(serde_json::json!({ "token_budget": budget })),
        )
    } else {
        let text = text.expect("guarded above: text is Some when no flag matched");
        (
            reqwest::Method::PATCH,
            "goal",
            Some(serde_json::json!({ "objective": text })),
        )
    };
    let value = route.call(method, endpoint, body).await?;
    print_json_or(&value, json, |value| print_session_goal(&session, value))?;
    Ok(())
}

pub(crate) async fn plan(
    config: &config::Config,
    config_path: &Path,
    _config_manager: &ConfigManager,
    session: String,
    desired: Option<String>,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    let value = match desired.as_deref() {
        None => route.call(reqwest::Method::GET, "plan-mode", None).await?,
        Some("on" | "enable" | "true") => {
            route
                .call(
                    reqwest::Method::PATCH,
                    "plan-mode",
                    Some(serde_json::json!({ "plan_mode": true })),
                )
                .await?
        }
        Some("off" | "disable" | "false") => {
            route
                .call(
                    reqwest::Method::PATCH,
                    "plan-mode",
                    Some(serde_json::json!({ "plan_mode": false })),
                )
                .await?
        }
        Some(other) => {
            anyhow::bail!("unknown plan state `{other}` — use `on` or `off` (or bare to read)");
        }
    };
    print_json_or(&value, json, |value| print_session_plan(&session, value))?;
    Ok(())
}

pub(crate) async fn swarm_tools(
    config: &config::Config,
    config_path: &Path,
    _config_manager: &ConfigManager,
    session: String,
    desired: Option<String>,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    let value = match desired.as_deref() {
        None => {
            route
                .call(reqwest::Method::GET, "swarm-tools", None)
                .await?
        }
        Some("on" | "enable" | "true") => {
            route
                .call(
                    reqwest::Method::PATCH,
                    "swarm-tools",
                    Some(serde_json::json!({ "swarm_tools": true })),
                )
                .await?
        }
        Some("off" | "disable" | "false") => {
            route
                .call(
                    reqwest::Method::PATCH,
                    "swarm-tools",
                    Some(serde_json::json!({ "swarm_tools": false })),
                )
                .await?
        }
        Some(other) => {
            anyhow::bail!(
                "unknown swarm-tools state `{other}` — use `on` or `off` (or bare to read)"
            );
        }
    };
    print_json_or(&value, json, |value| {
        print_session_swarm_tools(&session, value)
    })?;
    Ok(())
}

/// `oxagent sessions domain-tools <session> [all|clear|<tool>...]` — the CLI
/// sibling of `GET/PATCH /api/v1/sessions/:id/domain-tools`. Bare reads; a
/// list admits exactly those; `all` admits the whole table; `clear` empties
/// the admissions (keyword admission takes over again).
pub(crate) async fn domain_tools(
    config: &config::Config,
    config_path: &Path,
    _config_manager: &ConfigManager,
    session: String,
    tools: Vec<String>,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    let value = match tools.first().map(String::as_str) {
        None => {
            route
                .call(reqwest::Method::GET, "domain-tools", None)
                .await?
        }
        Some("all") => route
            .call(
                reqwest::Method::PATCH,
                "domain-tools",
                Some(serde_json::json!({ "domain_tools": shared::types::all_domain_tool_names() })),
            )
            .await?,
        Some("clear" | "none" | "off") => {
            route
                .call(
                    reqwest::Method::PATCH,
                    "domain-tools",
                    Some(serde_json::json!({ "domain_tools": [] })),
                )
                .await?
        }
        Some(_) => {
            let names: Vec<String> = tools
                .iter()
                .flat_map(|entry| entry.split_whitespace().map(str::to_string))
                .collect();
            route
                .call(
                    reqwest::Method::PATCH,
                    "domain-tools",
                    Some(serde_json::json!({ "domain_tools": names })),
                )
                .await?
        }
    };
    print_json_or(&value, json, |value| {
        print_session_domain_tools(&session, value)
    })?;
    Ok(())
}

/// `oxagent sessions roster <session> [directives...]` — the CLI sibling of
/// `GET/PATCH /api/v1/sessions/:id/grug-roster`. Bare reads; `auto` / `on` /
/// `off` set the Subagents surface; `workers <id>...` narrows the eligible
/// profiles (any role); `thinking <id>=<level>...` pins per-worker reasoning;
/// `clear` resets every axis. Set directives merge with the stored roster
/// (GET → apply → PATCH full) so each axis is settable alone; the route
/// itself replaces the payload wholesale.
pub(crate) async fn grug_roster(
    config: &config::Config,
    config_path: &Path,
    _config_manager: &ConfigManager,
    session: String,
    directives: Vec<String>,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    let value = match directives.first().map(String::as_str) {
        None | Some("show") => {
            route
                .call(reqwest::Method::GET, "grug-roster", None)
                .await?
        }
        Some("clear" | "reset") => {
            route
                .call(
                    reqwest::Method::PATCH,
                    "grug-roster",
                    Some(serde_json::json!({ "roster": null })),
                )
                .await?
        }
        Some("auto" | "on" | "off") => {
            route
                .call(
                    reqwest::Method::PATCH,
                    "grug-roster",
                    Some(serde_json::json!({ "roster": { "surface": directives[0] } })),
                )
                .await?
        }
        Some("workers") => {
            let mut names: Vec<String> = directives[1..]
                .iter()
                .flat_map(|entry| entry.split_whitespace().map(str::to_string))
                .collect();
            if names.is_empty() {
                anyhow::bail!("workers needs at least one profile id — bare reads the roster");
            }
            names.sort();
            names.dedup();
            route
                .call(
                    reqwest::Method::PATCH,
                    "grug-roster",
                    Some(serde_json::json!({ "roster": { "workers": names } })),
                )
                .await?
        }
        Some("thinking") => {
            let mut levels = std::collections::BTreeMap::new();
            for entry in directives[1..]
                .iter()
                .flat_map(|entry| entry.split_whitespace().map(str::to_string))
            {
                let Some((id, level)) = entry.split_once('=') else {
                    anyhow::bail!(
                        "thinking entries look like `<profile>=<level>` \
                         (off|minimal|low|medium|high), got `{entry}`"
                    );
                };
                levels.insert(id.to_string(), level.to_string());
            }
            if levels.is_empty() {
                anyhow::bail!(
                    "thinking needs at least one `<profile>=<level>` entry — bare reads the roster"
                );
            }
            route
                .call(
                    reqwest::Method::PATCH,
                    "grug-roster",
                    Some(serde_json::json!({ "roster": { "worker_reasoning": levels } })),
                )
                .await?
        }
        Some(other) => {
            anyhow::bail!(
                "unknown roster directive `{other}` — use auto|on|off, workers <id>..., \
                 thinking <id>=<level>..., or clear (or bare to read)"
            );
        }
    };
    print_json_or(&value, json, |value| {
        print_session_grug_roster(&session, value)
    })?;
    Ok(())
}

pub(crate) async fn swarm_board(
    config: &config::Config,
    config_path: &Path,
    _config_manager: &ConfigManager,
    session: String,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    route
        .read(reqwest::Method::GET, "swarm/board", None, json, |value| {
            print_session_swarm_board(&session, value)
        })
        .await?;
    Ok(())
}

pub(crate) async fn temperature(
    _config: &config::Config,
    _config_path: &Path,
    config_manager: &ConfigManager,
    session: String,
    value: Option<String>,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let value = session_override(
        config_manager,
        &session,
        "temperature",
        "temperature",
        value.as_deref(),
        |raw| {
            let temperature = raw.parse::<f64>().map_err(|_| {
                anyhow::anyhow!("temperature must be a number in [0.0, 2.0], got `{raw}`")
            })?;
            if !(0.0..=2.0).contains(&temperature) {
                anyhow::bail!("temperature must be in [0.0, 2.0], got {temperature}");
            }
            Ok(serde_json::json!(temperature))
        },
        base_url,
    )
    .await?;
    print_json_or(&value, json, |value| {
        print_session_temperature(&session, value)
    })?;
    Ok(())
}

pub(crate) async fn approval_policy(
    _config: &config::Config,
    _config_path: &Path,
    config_manager: &ConfigManager,
    session: String,
    policy: Option<String>,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let value = session_override(
        config_manager,
        &session,
        "approval-policy",
        "approval_policy",
        policy.as_deref(),
        |raw| {
            if !matches!(raw, "prompt" | "workspace" | "unattended") {
                anyhow::bail!(
                    "approval policy must be one of prompt|workspace|unattended, got `{raw}`"
                );
            }
            Ok(serde_json::json!(raw))
        },
        base_url,
    )
    .await?;
    print_json_or(&value, json, |value| {
        print_session_approval_policy(&session, value)
    })?;
    Ok(())
}

pub(crate) async fn sandbox(
    _config: &config::Config,
    _config_path: &Path,
    config_manager: &ConfigManager,
    session: String,
    mode: Option<String>,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let value = session_override(
        config_manager,
        &session,
        "sandbox",
        "sandbox_mode",
        mode.as_deref(),
        |raw| {
            if !matches!(raw, "non-main" | "full-access") {
                anyhow::bail!("sandbox mode must be one of non-main|full-access, got `{raw}`");
            }
            Ok(serde_json::json!(raw))
        },
        base_url,
    )
    .await?;
    print_json_or(&value, json, |value| print_session_sandbox(&session, value))?;
    Ok(())
}

pub(crate) async fn recovery_profile(
    _config: &config::Config,
    _config_path: &Path,
    config_manager: &ConfigManager,
    session: String,
    profile: Option<String>,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let value = session_override(
        config_manager,
        &session,
        "recovery-profile",
        "profile",
        profile.as_deref(),
        |raw| Ok(serde_json::json!(raw)),
        base_url,
    )
    .await?;
    print_json_or(&value, json, |value| {
        print_session_recovery_profile(&session, value)
    })?;
    Ok(())
}

pub(crate) async fn max_history_window(
    _config: &config::Config,
    _config_path: &Path,
    config_manager: &ConfigManager,
    session: String,
    window: Option<String>,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let value = session_override(
        config_manager,
        &session,
        "max-history-window",
        "max_history_window",
        window.as_deref(),
        |raw| {
            let window = raw.parse::<usize>().map_err(|_| {
                anyhow::anyhow!("max-history-window must be a whole number >= 1, got `{raw}`")
            })?;
            if window < 1 {
                anyhow::bail!("max-history-window must be >= 1, got {window}");
            }
            Ok(serde_json::json!(window))
        },
        base_url,
    )
    .await?;
    print_json_or(&value, json, |value| {
        print_session_max_history_window(&session, value)
    })?;
    Ok(())
}

pub(crate) async fn git_bootstrap(
    runtime: &runtime::OxAgentRuntime,
    session: String,
) -> anyhow::Result<()> {
    let workspace = runtime::checkpoints::session_workspace(runtime, &session).await?;
    match runtime::git::ensure_repository(&workspace).await? {
        true => println!(
            "Initialized {} as a Git repository with a baseline commit.",
            workspace.display()
        ),
        false => println!(
            "{} is already a Git repository — nothing changed.",
            workspace.display()
        ),
    }
    Ok(())
}

pub(crate) async fn checkpoints(
    config: &config::Config,
    config_path: &Path,
    session: String,
    base_url: Option<String>,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    let value = route
        .call(reqwest::Method::GET, "checkpoints", None)
        .await?;
    let entries = value
        .get("checkpoints")
        .and_then(|v| v.as_array())
        .map(|entries| entries.to_vec())
        .unwrap_or_default();
    if entries.is_empty() {
        println!("No checkpoints for session {session} (the workspace shadow repo has only its root commit).");
    } else {
        println!("Checkpoints for session {session} (newest first):");
        for entry in &entries {
            let hash = entry.get("hash").and_then(|v| v.as_str()).unwrap_or("");
            let subject = entry.get("subject").and_then(|v| v.as_str()).unwrap_or("");
            println!("  {hash}  {subject}");
        }
    }
    Ok(())
}

pub(crate) async fn checkpoint_restore(
    config: &config::Config,
    config_path: &Path,
    session: String,
    hash: String,
    base_url: Option<String>,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    let value = route
        .call(
            reqwest::Method::POST,
            "checkpoints/restore",
            Some(serde_json::json!({ "hash": hash })),
        )
        .await?;
    let reverted = value
        .get("reverted")
        .and_then(|v| v.as_array())
        .map(|paths| {
            paths
                .iter()
                .filter_map(|p| p.as_str().map(ToString::to_string))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    println!(
        "Workspace rewound to checkpoint {hash}: {} path(s) reverted.",
        reverted.len()
    );
    for path in &reverted {
        println!("  {path}");
    }
    Ok(())
}

pub(crate) async fn undo(
    config: &config::Config,
    config_path: &Path,
    session: String,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    route
        .read(reqwest::Method::POST, "undo", None, json, |value| {
            print_session_undo(&session, value)
        })
        .await?;
    Ok(())
}

pub(crate) async fn diff(
    config: &config::Config,
    config_path: &Path,
    session: String,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    route
        .read(reqwest::Method::GET, "diff", None, json, |value| {
            print_session_diff(&session, value)
        })
        .await?;
    Ok(())
}

pub(crate) async fn clear(
    config: &config::Config,
    config_path: &Path,
    session: String,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    route
        .read(reqwest::Method::POST, "clear", None, json, |value| {
            print_session_clear(&session, value)
        })
        .await?;
    Ok(())
}

pub(crate) async fn init(
    config: &config::Config,
    config_path: &Path,
    session: String,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    route
        .read(reqwest::Method::POST, "init", None, json, |value| {
            print_session_init(&session, value)
        })
        .await?;
    Ok(())
}

pub(crate) async fn work(
    config: &config::Config,
    config_path: &Path,
    session: String,
    base_url: Option<String>,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    let value = route.call(reqwest::Method::GET, "work", None).await?;
    // The raw work-state document — always pretty JSON (this is the
    // dump surface; the derived reads render human text).
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(())
}

pub(crate) async fn briefing(
    config: &config::Config,
    config_path: &Path,
    session: String,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    route
        .read(reqwest::Method::GET, "briefing", None, json, |value| {
            print_session_briefing(&session, value)
        })
        .await?;
    Ok(())
}

pub(crate) async fn stats(
    config: &config::Config,
    config_path: &Path,
    session: String,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    route
        .read(reqwest::Method::GET, "stats", None, json, |value| {
            print_session_stats(&session, value)
        })
        .await?;
    Ok(())
}

pub(crate) async fn consults(
    config: &config::Config,
    config_path: &Path,
    session: String,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    route
        .read(reqwest::Method::GET, "consults", None, json, |value| {
            print_session_consults(&session, value)
        })
        .await?;
    Ok(())
}

/// The `sessions subagents` read (the P3.2 naming follow-up): the same
/// persisted run family the swarm surface lists, presented as subagents so a
/// chat session's delegations are inspectable without swarm branding.
pub(crate) async fn session_subagents(
    config: &config::Config,
    config_path: &Path,
    session: String,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    route
        .read(reqwest::Method::GET, "swarm/runs", None, json, |value| {
            crate::render::print_session_subagents(&session, value)
        })
        .await?;
    Ok(())
}

/// The `sessions swarm-uptake` read (P2r): one row per persisted swarm run
/// with its terminal mechanics rollup (#2002) — the operator's answer to
/// "did delegation actually collaborate?". The list endpoint omits
/// `result_json`, so each run's snapshot is fetched (loopback, ≤ the
/// list's 20-run window).
pub(crate) async fn swarm_uptake(
    config: &config::Config,
    config_path: &Path,
    session: String,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    let runs = route.call(reqwest::Method::GET, "swarm/runs", None).await?;
    let mut uptake_rows = Vec::new();
    if let Some(list) = runs.get("runs").and_then(|value| value.as_array()) {
        for run in list {
            let Some(run_id) = run.get("swarm_run_id").and_then(|value| value.as_str()) else {
                continue;
            };
            let snapshot = route
                .call(reqwest::Method::GET, &format!("swarm/runs/{run_id}"), None)
                .await?;
            uptake_rows.push(serde_json::json!({
                "swarm_run_id": run.get("swarm_run_id"),
                "goal": run.get("goal"),
                "status": run.get("status"),
                "started_at": run.get("started_at"),
                "worker_count": run.get("worker_count"),
                "rollup": snapshot.get("result").and_then(|result| result.get("rollup")),
            }));
        }
    }
    let value = serde_json::json!({ "session_id": session, "runs": uptake_rows });
    print_json_or(&value, json, |value| {
        print_session_swarm_uptake(&session, value)
    })?;
    Ok(())
}

pub(crate) async fn inbox(
    config: &config::Config,
    config_path: &Path,
    session: String,
    dismiss: Option<String>,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    let dismissed = dismiss.as_deref();
    let value = if let Some(item_id) = dismissed {
        route
            .call(reqwest::Method::DELETE, &format!("inbox/{item_id}"), None)
            .await?
    } else {
        route.call(reqwest::Method::GET, "work", None).await?
    };
    print_json_or(&value, json, |value| {
        if dismissed.is_some() {
            // The DELETE response carries the remaining inbox — re-render
            // it so the dismissal is visible in the same listing.
            print_session_inbox_dismissed(&session, value);
        } else {
            print_session_inbox(&session, value);
        }
    })?;
    Ok(())
}

pub(crate) async fn feedback(
    config: &config::Config,
    config_path: &Path,
    session: String,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    route
        .read(
            reqwest::Method::GET,
            "session-feedback",
            None,
            json,
            |value| print_session_feedback(&session, value),
        )
        .await?;
    Ok(())
}

pub(crate) async fn export(
    config: &config::Config,
    config_path: &Path,
    session: String,
    output: Option<PathBuf>,
    format: Option<String>,
    base_url: Option<String>,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    let value = route.call(reqwest::Method::GET, "export", None).await?;
    match format.as_deref() {
        Some("md") | Some("markdown") => write_export(&export_markdown(&value), output.as_deref())?,
        _ => write_export(&serde_json::to_string_pretty(&value)?, output.as_deref())?,
    }
    Ok(())
}

/// The run-efficiency inspector: pure-DB read of a session's latest run and
/// its durable oxloop events — no gateway in the path, no model call.
pub(crate) async fn inspect(
    config: &config::Config,
    session: String,
    json: bool,
) -> anyhow::Result<()> {
    use crate::cli_util::load_memory;
    let memory = load_memory(config).await?;
    let runs = memory.list_agent_runs(&session, 1, false).await?;
    let Some(run) = runs.into_iter().next() else {
        anyhow::bail!(
            "session '{session}' has no runs (exact id required — `sessions list` shows ids)"
        );
    };
    let events = memory.read_agent_run_events(run.run_id.clone()).await?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "run": run,
                "events": events,
            }))?
        );
        return Ok(());
    }
    print!("{}", render_session_inspect(&run, &events));
    Ok(())
}

/// Efficiency family: the event names the inspector timeline shows (everything
/// the loop measures about itself, minus gate/nudge noise and per-call usage
/// rows — those roll up instead).
fn is_efficiency_event(name: &str) -> bool {
    name.starts_with("oxloop.prefix.")
        || name.starts_with("oxloop.compaction.")
        || name == "oxloop.request.shrunk"
        || name == "oxloop.context.pressure"
        || name == "oxloop.tool_output.truncation_pressure"
}

fn render_session_inspect(
    run: &runtime::memory::AgentRunRecord,
    events: &[runtime::memory::AgentRunEventRecord],
) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let hit = if run.cache_breakdown_calls > 0 && run.prompt_tokens > 0 {
        format!(
            "{:.1}%",
            run.cached_input_tokens as f64 * 100.0 / run.prompt_tokens as f64
        )
    } else {
        "n/a".to_string()
    };
    let _ = writeln!(out, "Run inspector — session {}", run.session_id);
    let _ = writeln!(
        out,
        "  run {} · {} · {} · started {}",
        run.run_id,
        run.status,
        run.model,
        run.started_at.to_rfc3339()
    );
    let _ = writeln!(
        out,
        "  tokens {} ({} prompt + {} completion) · cache {hit} ({} call(s) reported) · {} tool call(s)",
        run.total_tokens,
        run.prompt_tokens,
        run.completion_tokens,
        run.cache_breakdown_calls,
        run.total_tool_calls,
    );
    let timeline: Vec<&runtime::memory::AgentRunEventRecord> = events
        .iter()
        .filter(|e| is_efficiency_event(&e.name))
        .collect();
    let _ = writeln!(out, "  timeline ({} efficiency event(s)):", timeline.len());
    for event in timeline {
        let iter = event
            .iteration
            .map(|i| format!("iter {i}"))
            .unwrap_or_else(|| "start".to_string());
        let detail = if event.name == "oxloop.context.pressure" {
            event
                .payload
                .get("level")
                .and_then(|v| v.as_str())
                .map(|level| format!(" [{level}]"))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let _ = writeln!(
            out,
            "    {iter} · {}{detail} · {}",
            event.name, event.message
        );
    }
    // usage.captured rolls up instead of one row per LLM call.
    let usage: Vec<&runtime::memory::AgentRunEventRecord> = events
        .iter()
        .filter(|e| e.name == "oxloop.usage.captured")
        .collect();
    if !usage.is_empty() {
        let calls = usage.len();
        let reported = usage
            .iter()
            .filter(|e| {
                e.payload
                    .get("cache_breakdown_reported")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                    || e.payload
                        .pointer("/usage/cache_breakdown_reported")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
            })
            .count();
        let _ = writeln!(
            out,
            "  usage: {calls} captured call(s), {reported} with cache breakdown"
        );
    }
    out
}

pub(crate) async fn guidance(
    config: &config::Config,
    config_path: &Path,
    session: String,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    route
        .read(reqwest::Method::GET, "guidance", None, json, |value| {
            print_session_guidance(&session, value)
        })
        .await?;
    Ok(())
}

pub(crate) async fn tasks(
    config: &config::Config,
    config_path: &Path,
    session: String,
    add: Option<String>,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    if let Some(title) = add.as_deref() {
        route
            .call(
                reqwest::Method::POST,
                "tasks",
                Some(serde_json::json!({ "title": title })),
            )
            .await?;
    }
    route
        .read(reqwest::Method::GET, "tasks", None, json, |value| {
            if let Some(title) = add.as_deref() {
                println!("Added task: {title}");
            }
            print_session_tasks(&session, value);
        })
        .await?;
    Ok(())
}

pub(crate) async fn swarm(
    config: &config::Config,
    config_path: &Path,
    session: String,
    goal: String,
    agent: Option<String>,
    workers: Option<usize>,
    approval: Option<String>,
) -> anyhow::Result<()> {
    // The swarm launch path lives in the gateway: the runtime generation's
    // catalog and the run bindings admit the delegation tools to the planner
    // seat. POST the goal and print the planner's integrated response.
    // Requires a running gateway.
    if !crate::gateway_client::gateway_reachable(config).await {
        anyhow::bail!(
            "Grug Swarm requires a running gateway. Start one with \
         `oxagent gateway start`, then re-run this command."
        );
    }
    let mut body = serde_json::json!({ "goal": goal });
    if let Some(agent) = agent {
        body["agent"] = serde_json::json!(agent);
    }
    if let Some(workers) = workers {
        body["worker_count"] = serde_json::json!(workers);
    }
    if let Some(approval) = approval {
        body["approval_policy"] = serde_json::json!(approval);
    }
    let response = crate::gateway_client::gateway_json(
        config,
        Some(config_path),
        reqwest::Method::POST,
        &format!("api/v1/sessions/{session}/swarm"),
        Some(body),
        None,
    )
    .await?;
    if let Some(content) = response.get("content").and_then(|v| v.as_str()) {
        println!("{content}");
    } else {
        println!("{}", serde_json::to_string_pretty(&response)?);
    }
    Ok(())
}

pub(crate) async fn router_runs(
    config: &config::Config,
    config_path: &Path,
    session: String,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    route
        .read(reqwest::Method::GET, "router/runs", None, json, |value| {
            print_session_router_runs(&session, value)
        })
        .await?;
    Ok(())
}

pub(crate) async fn oxloop(
    config: &config::Config,
    config_path: &Path,
    session: String,
    limit: usize,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    route
        .read(
            reqwest::Method::GET,
            &format!("oxloop?limit={limit}"),
            None,
            json,
            print_oxloop_audit,
        )
        .await?;
    Ok(())
}

pub(crate) async fn status(
    config: &config::Config,
    config_path: &Path,
    session: String,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    route
        .read(reqwest::Method::GET, "context", None, json, |value| {
            print_session_status(&session, value)
        })
        .await?;
    Ok(())
}

pub(crate) async fn compact(
    config: &config::Config,
    config_path: &Path,
    session: String,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    route
        .read(
            reqwest::Method::POST,
            "compact",
            Some(serde_json::json!({})),
            json,
            |value| print_session_compact(&session, value),
        )
        .await?;
    Ok(())
}

pub(crate) async fn approvals(
    config: &config::Config,
    config_path: &Path,
    session: String,
    base_url: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    route
        .read(reqwest::Method::GET, "approvals", None, json, |value| {
            print_session_approvals(&session, value)
        })
        .await?;
    Ok(())
}

pub(crate) async fn memory(
    config: &config::Config,
    config_path: &Path,
    session: String,
    base_url: Option<String>,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    let value = route.call(reqwest::Method::GET, "memory", None).await?;
    match value.get("content").and_then(|v| v.as_str()) {
        Some(content) if !content.is_empty() => {
            println!("Project memory for session {session}:");
            println!("{content}");
        }
        _ => println!("No project memory for session {session}."),
    }
    Ok(())
}

pub(crate) async fn memory_clear(
    config: &config::Config,
    config_path: &Path,
    session: String,
    base_url: Option<String>,
) -> anyhow::Result<()> {
    let route = SessionRoute::new(config, config_path, &session, base_url);

    let value = route.call(reqwest::Method::DELETE, "memory", None).await?;
    let removed = value
        .get("removed")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if removed {
        println!("Project memory cleared for session {session}.");
    } else {
        println!("No project memory existed for session {session}.");
    }
    Ok(())
}

#[cfg(test)]
mod inspect_tests {
    use super::{is_efficiency_event, render_session_inspect};
    use runtime::memory::{AgentRunEventRecord, AgentRunRecord};

    fn run_record() -> AgentRunRecord {
        let mut run = AgentRunRecord {
            final_message_id: None,
            run_id: "r1".to_string(),
            session_id: "s1".to_string(),
            channel: "chat".to_string(),
            user_id: None,
            model: "m".to_string(),
            thread_id: "s1".to_string(),
            route_mode: None,
            requested_agent: None,
            selected_agent: None,
            status: "completed".to_string(),
            started_at: chrono::Utc::now(),
            finished_at: None,
            final_response: None,
            final_reasoning: None,
            error: None,
            total_tool_calls: 3,
            prompt_tokens: 1000,
            completion_tokens: 200,
            total_tokens: 1200,
            reported_reasoning_tokens: 0,
            reasoning_tokens_complete: true,
            estimated_reasoning_tokens: 0,
            usage_source: "provider_reported".to_string(),
            provider_attempts: None,
            provider_retry_count: None,
            provider_attempts_complete: false,
            cached_input_tokens: 900,
            cache_write_tokens: 100,
            cache_miss_tokens: 100,
            cache_breakdown_calls: 4,

            prompt_section_sizes: Vec::new(),
            tool_surface_bytes: None,
            reasoning_effort: None,
            thinking_style: None,
            harness_snapshot_id: Some(7),
            steps: Vec::new(),
            events: Vec::new(),
            command_approvals: Vec::new(),
        };
        run.model = "m".to_string();
        run
    }

    fn event(
        name: &str,
        iteration: Option<usize>,
        payload: serde_json::Value,
    ) -> AgentRunEventRecord {
        AgentRunEventRecord {
            event_id: "e".to_string(),
            run_id: "r1".to_string(),
            session_id: "s1".to_string(),
            name: name.to_string(),
            iteration,
            message: format!("{name} happened"),
            payload,
            created_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn efficiency_family_filters_gate_noise() {
        assert!(is_efficiency_event("oxloop.prefix.changed"));
        assert!(is_efficiency_event("oxloop.compaction.pruned"));
        assert!(is_efficiency_event("oxloop.request.shrunk"));
        assert!(is_efficiency_event("oxloop.context.pressure"));
        assert!(!is_efficiency_event("oxloop.completion_gate.nudge"));
        assert!(!is_efficiency_event("oxloop.tool.completed"));
    }

    #[test]
    fn render_shows_cache_coverage_honestly_and_the_timeline() {
        let events = vec![
            event(
                "oxloop.context.pressure",
                None,
                serde_json::json!({"level": "green"}),
            ),
            event("oxloop.prefix.changed", Some(3), serde_json::json!({})),
            event(
                "oxloop.completion_gate.nudge",
                Some(4),
                serde_json::json!({}),
            ),
            event(
                "oxloop.usage.captured",
                Some(4),
                serde_json::json!({"cache_breakdown_reported": true}),
            ),
        ];
        let out = render_session_inspect(&run_record(), &events);
        assert!(out.contains("cache 90.0% (4 call(s) reported)"), "{out}");
        assert!(out.contains("timeline (2 efficiency event(s))"), "{out}");
        assert!(
            out.contains("start · oxloop.context.pressure [green]"),
            "{out}"
        );
        assert!(out.contains("iter 3 · oxloop.prefix.changed"), "{out}");
        // Gate noise stays out of the timeline; usage rolls up instead.
        assert!(!out.contains("completion_gate.nudge ·"), "{out}");
        assert!(
            out.contains("usage: 1 captured call(s), 1 with cache breakdown"),
            "{out}"
        );
    }

    #[test]
    fn zero_coverage_cache_reads_as_n_a() {
        let mut run = run_record();
        run.cache_breakdown_calls = 0;
        run.cached_input_tokens = 0;
        let out = render_session_inspect(&run, &[]);
        assert!(out.contains("cache n/a (0 call(s) reported)"), "{out}");
    }
}
