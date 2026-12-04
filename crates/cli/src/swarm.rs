use super::*;

/// `oxagent analytics` — aggregates benchmark results straight from memory via
/// the shared `runtime::benchmarks::aggregate` function. Same numbers the UI dashboard
/// shows. No HTTP.
/// One-command Grug Swarm: workspace + session + pinned objective + launch.
///
/// Collapses the five-step manual setup (create dir, create session, PATCH
/// project root, `git-bootstrap`, pin goal) into a single command. Git
/// bootstrap itself happens in the gateway — at session create for a fresh
/// `project_folder`, and defensively again at swarm launch — so the operator
/// never runs it by hand.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn command_swarm(
    config_path: Option<PathBuf>,
    goal: &str,
    dir: Option<std::path::PathBuf>,
    title: Option<String>,
    agent: Option<String>,
    workers: Option<Vec<String>>,
    approval: Option<String>,
    sandbox: Option<String>,
    apply_policy: Option<String>,
    wait: bool,
    json: bool,
    base_url: Option<String>,
) -> anyhow::Result<()> {
    use crate::gateway_client::{gateway_json, gateway_reachable};

    let config_manager = ConfigManager::new(config_path).await?;
    let config = config_manager.get().await.clone();
    let config_path_ref = config_manager.path();

    let goal = goal.trim();
    anyhow::ensure!(!goal.is_empty(), "swarm goal must not be empty");
    if !gateway_reachable(&config).await {
        anyhow::bail!(
            "Grug Swarm requires a running gateway. Start one with \
             `oxagent gateway start`, then re-run this command."
        );
    }

    // 1. Workspace directory: an explicit --dir (must be empty or fresh) or a
    //    unique `oxagent-swarm-<slug>` folder under the current directory.
    let workspace = match dir {
        Some(dir) => {
            anyhow::ensure!(
                dir.is_absolute(),
                "--dir must be an absolute path (got {})",
                dir.display()
            );
            if !dir.exists() {
                std::fs::create_dir_all(&dir)?;
            }
            let empty = dir
                .read_dir()
                .map(|mut entries| entries.next().is_none())
                .unwrap_or(false);
            anyhow::ensure!(
                empty,
                "workspace {} exists and is not empty — pass a fresh --dir",
                dir.display()
            );
            dir
        }
        None => {
            let cwd = std::env::current_dir()?;
            let base = cwd.join(format!("oxagent-swarm-{}", swarm_workspace_slug(goal)));
            let workspace = unique_directory(&base);
            std::fs::create_dir_all(&workspace)?;
            workspace
        }
    };

    // 2. Create the session bound to the workspace. `project_folder` makes the
    //    gateway own the binding AND git-initialize the fresh folder, so swarm
    //    worktree isolation is available immediately.
    let title = title.unwrap_or_else(|| format!("Swarm: {goal}"));
    let created = gateway_json(
        &config,
        Some(config_path_ref),
        reqwest::Method::POST,
        "/api/v1/sessions",
        Some(serde_json::json!({
            "title": title,
            "project_root": workspace.to_string_lossy(),
            "create_project_root": true,
        })),
        base_url.clone(),
    )
    .await?;
    let session_id = created
        .get("session_id")
        .and_then(|value| value.as_str())
        .ok_or_else(|| anyhow::anyhow!("gateway returned no session_id: {created}"))?
        .to_string();

    // 3. Pin the objective (the `/goal` the planner's brief re-injects).
    let _ = gateway_json(
        &config,
        Some(config_path_ref),
        reqwest::Method::PATCH,
        &format!("/api/v1/sessions/{session_id}/objective"),
        Some(serde_json::json!({ "objective": goal })),
        base_url.clone(),
    )
    .await?;

    // 4. Launch the swarm.
    let mut body = serde_json::json!({ "goal": goal });
    if let Some(agent) = agent {
        body["agent"] = serde_json::json!(agent);
    }
    if let Some(workers) = workers {
        body["workers"] = serde_json::json!(workers);
    }
    if let Some(approval) = approval {
        body["approval_policy"] = serde_json::json!(approval);
    }
    if let Some(sandbox) = sandbox {
        body["sandbox_mode"] = serde_json::json!(sandbox);
    }
    if let Some(apply_policy) = apply_policy {
        body["apply_policy"] = serde_json::json!(apply_policy);
    }
    let launch = gateway_json(
        &config,
        Some(config_path_ref),
        reqwest::Method::POST,
        &format!("/api/v1/sessions/{session_id}/swarm"),
        Some(body),
        base_url.clone(),
    )
    .await?;
    let run_id = launch
        .get("swarm_run_id")
        .and_then(|value| value.as_str())
        .ok_or_else(|| anyhow::anyhow!("gateway returned no swarm_run_id: {launch}"))?
        .to_string();

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "workspace": workspace.to_string_lossy(),
                "session_id": session_id,
                "swarm_run_id": run_id,
                "planner": launch.get("planner"),
                "workers": launch.get("workers"),
            }))?
        );
    } else {
        println!("Workspace:  {}", workspace.display());
        println!("Session:    {session_id}");
        println!(
            "Planner:    {}",
            launch.get("planner").cloned().unwrap_or_default()
        );
        println!(
            "Workers:    {}",
            launch
                .get("workers")
                .and_then(|value| value.as_array())
                .map(|list| list
                    .iter()
                    .filter_map(|value| value.as_str())
                    .collect::<Vec<_>>()
                    .join(", "))
                .unwrap_or_default()
        );
        println!("Swarm run:  {run_id}");
    }

    // 5. Optional block until terminal. Ctrl-C is the escape hatch — the run
    //    itself keeps going in the gateway either way.
    if wait {
        wait_for_swarm_run_live(
            &config,
            Some(config_path_ref),
            &session_id,
            &run_id,
            json,
            base_url,
        )
        .await?;
    } else {
        println!("(running — `oxagent sessions swarm` surface or --wait to follow)");
    }
    Ok(())
}

/// Poll a swarm run snapshot until it reaches a terminal state, then print the
/// outcome. A heartbeat line every ~30s keeps the operator oriented on long
/// runs without spamming per-poll output.
async fn wait_for_swarm_run(
    config: &config::Config,
    config_path: Option<&std::path::Path>,
    session_id: &str,
    run_id: &str,
    json: bool,
    base_url: Option<String>,
) -> anyhow::Result<()> {
    let path = format!("/api/v1/sessions/{session_id}/swarm/runs/{run_id}");
    let mut polls: u32 = 0;
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let snapshot = crate::gateway_client::gateway_json(
            config,
            config_path,
            reqwest::Method::GET,
            &path,
            None,
            base_url.clone(),
        )
        .await?;
        let status = snapshot
            .get("status")
            .and_then(|value| value.as_str())
            .unwrap_or("unknown")
            .to_string();
        polls += 1;
        if !json && polls.is_multiple_of(15) {
            let children = snapshot
                .get("children")
                .and_then(|value| value.as_array())
                .map(|list| list.len())
                .unwrap_or(0);
            println!("[{polls} polls] still {status} ({children} children)…");
        }
        if matches!(status.as_str(), "completed" | "failed" | "cancelled") {
            if json {
                println!("{}", serde_json::to_string_pretty(&snapshot)?);
            } else {
                println!("Status:     {status}");
                if let Some(error) = snapshot.get("error").and_then(|v| v.as_str()) {
                    println!("Error:      {error}");
                }
                if let Some(result) = snapshot.get("result").and_then(|v| v.as_object()) {
                    if let Some(content) = result.get("content").and_then(|value| value.as_str()) {
                        println!("--- planner result ---");
                        println!("{content}");
                    }
                }
            }
            return Ok(());
        }
    }
}

/// Live `--wait`: subscribe to the per-run SSE stream and render the Big
/// Brain's planning turn and the children's progress as they happen, then
/// fetch the terminal snapshot for the summary. Falls back to the snapshot
/// poll ([`wait_for_swarm_run`]) when the stream can't be read (older
/// gateway, proxy that buffers SSE) — `--wait` never fails just because the
/// live view is unavailable. `--json` keeps the pure poll shape.
async fn wait_for_swarm_run_live(
    config: &config::Config,
    config_path: Option<&std::path::Path>,
    session_id: &str,
    run_id: &str,
    json: bool,
    base_url: Option<String>,
) -> anyhow::Result<()> {
    if json {
        return wait_for_swarm_run(config, config_path, session_id, run_id, json, base_url).await;
    }
    let url = crate::gateway_client::api_url(
        &crate::gateway_client::gateway_base_url(config),
        &format!("api/v1/sessions/{session_id}/swarm/runs/{run_id}/events"),
    );
    let response = reqwest::Client::builder()
        .no_proxy()
        .build()?
        .get(&url)
        .bearer_auth(crate::gateway_client::gateway_token(config, config_path))
        .send()
        .await;
    let response = match response {
        Ok(response) if response.status().is_success() => response,
        Ok(response) => {
            eprintln!(
                "(live stream unavailable: HTTP {} — falling back to polling)",
                response.status()
            );
            return wait_for_swarm_run(config, config_path, session_id, run_id, json, base_url)
                .await;
        }
        Err(error) => {
            eprintln!("(live stream unavailable: {error} — falling back to polling)");
            return wait_for_swarm_run(config, config_path, session_id, run_id, json, base_url)
                .await;
        }
    };

    let mut stream = response.bytes_stream();
    let mut buffer: Vec<u8> = Vec::new();
    let mut renderer = LiveSwarmRenderer::default();
    loop {
        let Some(chunk) = futures::StreamExt::next(&mut stream).await else {
            break;
        };
        let chunk = chunk?;
        buffer.extend_from_slice(&chunk);
        // SSE frames end with a blank line.
        while let Some(pos) = find_frame_end(&buffer) {
            let frame: Vec<u8> = buffer.drain(..pos).collect();
            if renderer.render_frame(&String::from_utf8_lossy(&frame)) {
                // Terminal frame: fetch + print the final snapshot.
                return wait_for_swarm_run_once(config, config_path, session_id, run_id, base_url)
                    .await;
            }
        }
    }
    // Stream ended without a terminal frame (gateway restart, proxy cut).
    // The poll loop is the honest fallback for the outcome.
    eprintln!("(live stream ended — falling back to polling)");
    wait_for_swarm_run(config, config_path, session_id, run_id, json, base_url).await
}

/// Find the `\n\n` frame boundary, returning the byte length INCLUDING it.
fn find_frame_end(buffer: &[u8]) -> Option<usize> {
    buffer
        .windows(2)
        .position(|w| w == b"\n\n")
        .map(|pos| pos + 2)
}

/// Fetch the snapshot once and print the terminal summary (the poll loop's
/// terminal branch, extracted).
async fn wait_for_swarm_run_once(
    config: &config::Config,
    config_path: Option<&std::path::Path>,
    session_id: &str,
    run_id: &str,
    base_url: Option<String>,
) -> anyhow::Result<()> {
    let path = format!("/api/v1/sessions/{session_id}/swarm/runs/{run_id}");
    let snapshot = crate::gateway_client::gateway_json(
        config,
        config_path,
        reqwest::Method::GET,
        &path,
        None,
        base_url,
    )
    .await?;
    let status = snapshot
        .get("status")
        .and_then(|value| value.as_str())
        .unwrap_or("unknown")
        .to_string();
    println!("Status:     {status}");
    if let Some(error) = snapshot.get("error").and_then(|v| v.as_str()) {
        println!("Error:      {error}");
    }
    if let Some(result) = snapshot.get("result").and_then(|v| v.as_object()) {
        if let Some(content) = result.get("content").and_then(|value| value.as_str()) {
            println!("--- planner result ---");
            println!("{content}");
        }
    }
    Ok(())
}

/// Renders one SSE frame of the per-run swarm stream to the terminal: the
/// planner's tool milestones, child tool timelines, and wave progress. Text
/// and reasoning deltas are deliberately NOT streamed — the planner's final
/// answer already prints in the terminal summary, and per-token CLI output
/// during a delegation run is noise, not signal.
#[derive(Default)]
pub(crate) struct LiveSwarmRenderer {
    reasoning_hinted: bool,
}

impl LiveSwarmRenderer {
    /// Returns true when the frame was the terminal `swarm.completed`.
    pub(crate) fn render_frame(&mut self, frame: &str) -> bool {
        let mut event_name = "";
        let mut data = String::new();
        for line in frame.lines() {
            if let Some(name) = line.strip_prefix("event: ") {
                event_name = name;
            } else if let Some(payload) = line.strip_prefix("data: ") {
                data.push_str(payload);
            }
        }
        if data.is_empty() {
            return false;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&data) else {
            return false;
        };
        match event_name {
            "swarm.progress" => {
                if let Ok(progress) =
                    serde_json::from_value::<shared::swarm::SwarmProgressEvent>(value)
                {
                    let phase = match progress.phase {
                        shared::swarm::SwarmPhase::Started => "started",
                        shared::swarm::SwarmPhase::Completed => "completed",
                        shared::swarm::SwarmPhase::MaxIterations => "out of turns",
                        shared::swarm::SwarmPhase::Cancelled => "stopped",
                        shared::swarm::SwarmPhase::Failed => "failed",
                    };
                    println!(
                        "▸ wave {} · child {}/{} {phase} — {}",
                        progress.wave_index,
                        progress.child_index,
                        progress.wave_size,
                        progress.specialist
                    );
                }
            }
            "swarm.completed" => return true,
            "oxloop.event" => self.render_activity(&value),
            _ => {}
        }
        false
    }

    fn render_activity(&mut self, envelope: &serde_json::Value) {
        let Some(activity) = envelope.get("activity") else {
            return;
        };
        let kind = activity.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let swarm = envelope.get("swarm");
        let tag = match swarm {
            Some(swarm) => {
                let wave = swarm
                    .get("wave_index")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                let child = swarm
                    .get("child_index")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                format!(" [wave {wave} · child {child}]")
            }
            None => String::new(),
        };
        match kind {
            "tool_started" => {
                let summary = activity
                    .get("summary")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let tool = activity
                    .get("tool_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if !summary.is_empty() {
                    println!("  ▸{tag} {summary}");
                } else if !tool.is_empty() {
                    println!("  ▸{tag} running {tool}");
                }
            }
            "tool_completed" => {
                let summary = activity
                    .get("summary")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let ok = activity.get("success").and_then(|v| v.as_bool());
                let ms = activity.get("duration_ms").and_then(|v| v.as_u64());
                let glyph = if ok == Some(false) { "✗" } else { "✓" };
                let duration = ms.map(|ms| format!(" ({ms}ms)")).unwrap_or_default();
                if !summary.is_empty() {
                    println!("  {glyph}{tag} {summary}{duration}");
                }
            }
            "approval_requested" => {
                let tool = activity
                    .get("tool_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("tool");
                println!("  ⏸{tag} approval requested: {tool}");
            }
            "reasoning_delta" if !self.reasoning_hinted => {
                self.reasoning_hinted = true;
                println!("· planning…");
            }
            _ => {}
        }
    }
}

/// A filesystem-safe slug derived from the goal: lowercase alphanumerics,
/// dashes for everything else, runs collapsed, capped at 40 chars. Falls back
/// to "run" when the goal carries no usable characters.
pub(crate) fn swarm_workspace_slug(goal: &str) -> String {
    let mut slug: String = goal
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    while slug.contains("--") {
        slug = slug.replace("--", "-");
    }
    let trimmed = slug.trim_matches('-').to_string();
    let mut out: String = trimmed.chars().take(40).collect();
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "run".to_string()
    } else {
        out
    }
}

/// The first non-existent path at `base`, `base-2`, `base-3`, … so repeated
/// one-command launches against the same goal never collide.
pub(crate) fn unique_directory(base: &std::path::Path) -> std::path::PathBuf {
    if !base.exists() {
        return base.to_path_buf();
    }
    let stem = base
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "oxagent-swarm".to_string());
    for suffix in 2.. {
        let candidate = base.with_file_name(format!("{stem}-{suffix}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    unreachable!("the suffix counter cannot exhaust u32")
}
