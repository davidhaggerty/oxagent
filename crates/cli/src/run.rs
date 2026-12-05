//! Headless single-run driver (`oxagent run`) — the runner prerequisite for
//! container/eval drivers (Pier et al.). One message in, a versioned JSON
//! envelope out on stdout carrying the durable result of exactly one OxAgent
//! run: status, final response, token usage, and the full serialized
//! trajectory. The run itself goes through the ordinary runtime path
//! (`RuntimeBuilder` → session → `AgentPool`) — no second runtime.
//!
//! I/O contract: stdout is JSON-only; every log and progress line goes to
//! stderr. Launch failures (bad flags, config that will not build) report on
//! stderr with a non-zero exit and no envelope — there is no session or run
//! to describe yet. Once the runtime is up the envelope is always emitted,
//! success or failure, and the exit code is 0 only for a `completed` run.
//!
//! Hermetic defaults: without `-c` the command builds `Config::default()`,
//! points the memory store at an ephemeral temp dir, and never touches the
//! operator's OS config dir — so user sessions, history, and stored secrets
//! cannot leak into a container run. Approvals are forced `unattended`: a
//! headless run has nobody to approve anything.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, Context};
use chrono::{DateTime, Utc};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use config::{ApprovalPolicy, Config, ConfigManager};
use shared::activity::AgentActivity;

/// Version stamped on every envelope; bump on any shape change.
pub(crate) const RUN_OUTPUT_SCHEMA: &str = "oxagent.run.v1";

/// Channel recorded on the session and the trajectory rows this command
/// produces — distinct from `cli`/`gateway` so drivers' runs are visible as
/// headless work in projections.
pub(crate) const RUN_CHANNEL: &str = "headless";

/// Profile id minted for `--base-url` runs. It lands in the ephemeral
/// process's own provider store and pins `default_agent` for the run.
const HEADLESS_PROFILE_ID: &str = "headless";

/// The wire shape of `oxagent run`, versioned by [`RUN_OUTPUT_SCHEMA`].
/// `status` mirrors `TrajectoryRecord.status` (`completed`, `cancelled`,
/// `llm_error`, `max_iterations`, …); on a mid-launch failure (no run ever
/// started) it is `"error"` with `run_id: null`.
#[derive(Debug, serde::Serialize)]
pub(crate) struct RunOutput {
    pub(crate) schema: &'static str,
    pub(crate) session_id: String,
    pub(crate) run_id: Option<String>,
    pub(crate) status: String,
    pub(crate) final_response: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) agent: String,
    pub(crate) workspace: String,
    pub(crate) started_at: DateTime<Utc>,
    pub(crate) finished_at: DateTime<Utc>,
    pub(crate) usage: RunUsage,
    pub(crate) trajectory: Option<serde_json::Value>,
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct RunUsage {
    pub(crate) prompt_tokens: usize,
    pub(crate) completion_tokens: usize,
    pub(crate) total_tokens: usize,
    pub(crate) cached_input_tokens: u64,
    pub(crate) cache_write_tokens: u64,
    pub(crate) cache_miss_tokens: u64,
    pub(crate) usage_source: String,
}

impl RunOutput {
    pub(crate) fn from_trajectory(
        session_id: &str,
        workspace: &Path,
        started_at: DateTime<Utc>,
        finished_at: DateTime<Utc>,
        selected: &str,
        trajectory: runtime::agent::TrajectoryRecord,
    ) -> Self {
        Self {
            schema: RUN_OUTPUT_SCHEMA,
            session_id: session_id.to_string(),
            run_id: Some(trajectory.run_id.clone()),
            status: trajectory.status.clone(),
            final_response: trajectory.final_response.clone(),
            error: trajectory.error.clone(),
            agent: selected.to_string(),
            workspace: workspace.display().to_string(),
            started_at,
            finished_at,
            usage: RunUsage {
                prompt_tokens: trajectory.prompt_tokens,
                completion_tokens: trajectory.completion_tokens,
                total_tokens: trajectory.total_tokens,
                cached_input_tokens: trajectory.cached_input_tokens,
                cache_write_tokens: trajectory.cache_write_tokens,
                cache_miss_tokens: trajectory.cache_miss_tokens,
                usage_source: trajectory.usage_source.clone(),
            },
            trajectory: Some(serde_json::to_value(&trajectory).unwrap_or(serde_json::Value::Null)),
        }
    }

    pub(crate) fn launch_error(
        session_id: &str,
        workspace: &Path,
        requested_agent: Option<&str>,
        started_at: DateTime<Utc>,
        error: &str,
    ) -> Self {
        Self {
            schema: RUN_OUTPUT_SCHEMA,
            session_id: session_id.to_string(),
            run_id: None,
            status: "error".to_string(),
            final_response: None,
            error: Some(error.to_string()),
            agent: requested_agent.unwrap_or("auto").to_string(),
            workspace: workspace.display().to_string(),
            started_at,
            finished_at: Utc::now(),
            usage: RunUsage {
                prompt_tokens: 0,
                completion_tokens: 0,
                total_tokens: 0,
                cached_input_tokens: 0,
                cache_write_tokens: 0,
                cache_miss_tokens: 0,
                usage_source: "none".to_string(),
            },
            trajectory: None,
        }
    }
}

/// Exit-code mapping: only a `completed` run is a success for the driver;
/// `cancelled` (SIGTERM/Ctrl-C), `max_iterations`, `llm_error`, and the
/// launch-failure `"error"` all read as failures with the envelope telling
/// them apart.
pub(crate) fn run_succeeded(status: &str) -> bool {
    status == "completed"
}

/// Validate and provision `--workspace`: absolute, created when absent,
/// canonicalized (the session project-root stamp requires a canonical path).
pub(crate) fn resolve_workspace(workspace: &Path) -> anyhow::Result<PathBuf> {
    if !workspace.is_absolute() {
        bail!(
            "--workspace must be an absolute path (got '{}')",
            workspace.display()
        );
    }
    if !workspace.exists() {
        std::fs::create_dir_all(workspace)
            .with_context(|| format!("creating workspace {}", workspace.display()))?;
    }
    workspace
        .canonicalize()
        .with_context(|| format!("resolving workspace {}", workspace.display()))
}

/// Progress sink: milestones only, stderr only. Deltas, status pings, and
/// context snapshots stay off a container's log — the envelope is the result,
/// stderr is the timeline of what the run did to get there.
pub(crate) fn headless_sink() -> runtime::agent::ActivitySink {
    Arc::new(|event| match &event.activity {
        AgentActivity::RunStarted { label } => {
            eprintln!("{}", crate::style::dim(&format!("run started: {label}")));
        }
        AgentActivity::ToolStarted {
            tool_name, summary, ..
        } => {
            eprintln!(
                "{}",
                crate::style::dim(&format!("· {tool_name}: {summary}"))
            );
        }
        AgentActivity::ToolCompleted {
            tool_name,
            success,
            duration_ms,
            error,
            ..
        } => match (success, error) {
            (true, _) => eprintln!(
                "{}",
                crate::style::dim(&format!("· {tool_name} ok ({duration_ms}ms)"))
            ),
            (false, Some(error)) => eprintln!(
                "{}",
                crate::style::dim(&format!("· {tool_name} failed ({duration_ms}ms): {error}"))
            ),
            (false, None) => eprintln!(
                "{}",
                crate::style::dim(&format!("· {tool_name} failed ({duration_ms}ms)"))
            ),
        },
        AgentActivity::RunCompleted { status, error, .. } => match error {
            Some(error) => eprintln!("{status}: {error}"),
            None => eprintln!("{status}"),
        },
        _ => {}
    })
}

/// SIGTERM/SIGINT → the run's own `CancellationToken`, so a container/Pier
/// timeout finalizes the run terminal (persisted status `cancelled`) instead
/// of stranding a `running` row for the zombie reaper to mislabel. A second
/// signal force-quits if finalization is genuinely stuck — the interactive
/// CLI's contract, headless-shaped.
fn install_headless_signal_handler(cancellation: CancellationToken) {
    tokio::spawn(async move {
        #[cfg(unix)]
        let mut terminate = {
            use tokio::signal::unix::{signal, SignalKind};
            match signal(SignalKind::terminate()) {
                Ok(stream) => stream,
                Err(error) => {
                    tracing::warn!(%error, "SIGTERM handler unavailable; Ctrl-C still cancels");
                    return;
                }
            }
        };
        #[cfg(unix)]
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = terminate.recv() => {}
        }
        #[cfg(not(unix))]
        let _ = tokio::signal::ctrl_c().await;

        eprintln!(
            "{}",
            crate::style::dim("signal received — cancelling the run and finalizing terminal state")
        );
        cancellation.cancel();
        // Grace window: the runner polls the token every 50ms and wraps the
        // iteration up. If the process is still alive after it, the next
        // signal (or the driver's SIGKILL escalation) decides.
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        eprintln!("run did not finalize within the grace window; exiting");
        std::process::exit(130);
    });
}

/// The `oxagent run` invocation — the clap variant fields, grouped so the
/// command handler stays a single readable signature.
pub(crate) struct RunParams {
    pub(crate) config_path: Option<PathBuf>,
    pub(crate) message: String,
    pub(crate) workspace: PathBuf,
    pub(crate) output: Option<PathBuf>,
    pub(crate) agent: Option<String>,
    pub(crate) max_turns: Option<usize>,
    pub(crate) base_url: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) api_key_env: Option<String>,
}

pub(crate) async fn command_run(params: RunParams) -> anyhow::Result<bool> {
    let RunParams {
        config_path,
        message,
        workspace,
        output,
        agent,
        max_turns,
        base_url,
        model,
        api_key_env,
    } = params;
    let workspace = resolve_workspace(&workspace)?;
    if let Some(name) = &api_key_env {
        if std::env::var(name).unwrap_or_default().trim().is_empty() {
            bail!("--api-key-env names environment variable '{name}', but it is unset or empty");
        }
    }

    // Ephemeral state dir for the no-config path, declared before the runtime
    // so the DB connection drops (with the runtime) before the dir is removed.
    let ephemeral_state = if config_path.is_none() {
        Some(tempfile::tempdir().context("creating ephemeral state dir")?)
    } else {
        None
    };
    let mut config: Config = match &config_path {
        Some(path) => ConfigManager::new(Some(path.clone()))
            .await
            .with_context(|| format!("loading config {}", path.display()))?
            .get()
            .await
            .clone(),
        None => Config::default(),
    };
    if let Some(dir) = &ephemeral_state {
        config.agent.memory_path = dir.path().join("memory.db");
    }

    let migrated = config.multi_agent.catalog_version.is_some();
    if migrated {
        runtime::read_provider_catalog(&mut config)?;
        config.agent.memory_path = config.resolved_memory_path();
    }

    if let Some(base_url) = base_url {
        // clap enforces model-with-base-url; minting goes through the same
        // serde shape a `[multi_agent.agents.headless]` TOML block would, so
        // the crate's own field defaults apply and no second default table
        // exists to drift.
        let profile: runtime::llm_providers::AgentConfig =
            serde_json::from_value(serde_json::json!({
                "name": HEADLESS_PROFILE_ID,
                "provider": {
                    "base_url": base_url,
                    "model": model.expect("clap requires --model with --base-url"),
                    "api_key_ref": api_key_env.map(|name| format!("env:{name}")),
                },
            }))
            .context("building the headless provider profile")?;
        config
            .multi_agent
            .agents
            .insert(HEADLESS_PROFILE_ID.to_string(), profile);
        config.multi_agent.default_agent = Some(HEADLESS_PROFILE_ID.to_string());
    }

    config.agent.workspace = workspace.clone();
    // A headless driver has nobody to approve a gate: unattended, always —
    // even with an operator-supplied -c config that says otherwise.
    config.security.approval_policy = ApprovalPolicy::Unattended;
    if let Some(turns) = max_turns {
        if turns == 0 {
            bail!("--max-turns must be at least 1");
        }
        config.agent.max_iterations = turns;
        // Selecting a profile replaces the global knobs with its behavior
        // table, so pin the profile-level cap too — only the selected profile
        // runs, but which one that is depends on --agent/-c.
        for profile in config.multi_agent.agents.values_mut() {
            profile.behavior.max_iterations = turns;
        }
    }
    config
        .validate()
        .map_err(|error| anyhow::anyhow!("run config invalid: {error}"))?;

    let builder = runtime::RuntimeBuilder::new(config.clone()).await?;
    let runtime = if migrated {
        builder.with_resolved_catalog()
    } else {
        builder
    }
    .build()
    .await?;
    match runtime.recover_startup().await {
        Ok(report) => {
            if report.benchmark_runs > 0 {
                eprintln!(
                    "{}",
                    crate::style::dim(&format!(
                        "re-queued {} interrupted benchmark runs",
                        report.benchmark_runs
                    ))
                );
            }
            if report.swarm_worktrees > 0 {
                eprintln!(
                    "{}",
                    crate::style::dim(&format!(
                        "pruned {} orphaned swarm worktrees",
                        report.swarm_worktrees
                    ))
                );
            }
        }
        Err(error) => tracing::warn!(%error, "Startup recovery failed; continuing"),
    }

    let session_id = Uuid::new_v4().to_string();
    runtime
        .sessions()
        .create(&session_id, None, RUN_CHANNEL)
        .await
        .context("creating the run session")?;
    runtime
        .sessions()
        .set_project(&session_id, Some(&workspace.display().to_string()))
        .await
        .context("stamping the session project root")?;

    let generation = runtime.generation();
    let agents = generation.agents.clone();
    let bindings = crate::agent::cli_run_bindings(
        &generation,
        &session_id,
        runtime.approvals().session_grants(&session_id),
        // Unattended auto-approves by policy; no broker ever parks a gate.
        None,
        // The forced Unattended above must be the dial the tool gates see —
        // nothing answers a floater in a headless driver.
        Some(config.security.approval_policy),
    );
    install_headless_signal_handler(bindings.cancellation.clone());
    let emitter = runtime::agent::ActivityEmitter::new(
        headless_sink(),
        runtime::agent::ActivityContext {
            session_id: Arc::from(session_id.as_str()),
            run_id: Arc::from(bindings.run_id.as_str()),
            parent_session_id: None,
            swarm: None,
        },
    );

    let started_at = Utc::now();
    let result = agents
        .run_to_trajectory(
            session_id.clone(),
            &message,
            RUN_CHANNEL,
            None,
            agent.as_deref(),
            emitter,
            bindings,
        )
        .await;
    let finished_at = Utc::now();

    let envelope = match result {
        Ok((selected, trajectory)) => {
            eprintln!(
                "{}",
                crate::style::dim(&format!("run {} — {}", trajectory.status, selected))
            );
            RunOutput::from_trajectory(
                &session_id,
                &workspace,
                started_at,
                finished_at,
                &selected,
                trajectory,
            )
        }
        Err(error) => {
            let rendered = error.to_string();
            eprintln!("run failed: {rendered}");
            RunOutput::launch_error(
                &session_id,
                &workspace,
                agent.as_deref(),
                started_at,
                &rendered,
            )
        }
    };

    let payload =
        serde_json::to_string_pretty(&envelope).context("serializing the run envelope")?;
    if let Some(output) = &output {
        if let Some(parent) = output
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        std::fs::write(output, payload.as_bytes())
            .with_context(|| format!("writing {}", output.display()))?;
    }
    println!("{payload}");
    Ok(run_succeeded(&envelope.status))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trajectory_from_json() -> runtime::agent::TrajectoryRecord {
        serde_json::from_value(serde_json::json!({
            "run_id": "run-1",
            "session_id": "session-1",
            "channel": "headless",
            "user_id": null,
            "user_message": "do the thing",
            "model": "test-model",
            "route_context": null,
            "started_at": "2026-09-20T12:00:00Z",
            "finished_at": "2026-09-20T12:00:05Z",
            "status": "completed",
            "final_response": "done",
            "final_reasoning": null,
            "error": null,
            "steps": [],
            "prompt_tokens": 10,
            "completion_tokens": 5,
            "total_tokens": 15,
            "reported_reasoning_tokens": 0,
            "reasoning_tokens_complete": true,
            "estimated_reasoning_tokens": 0,
            "usage_source": "provider",
            "provider_attempts": 1,
            "provider_retry_count": 0,
            "provider_attempts_complete": true,
            "cached_input_tokens": 0,
            "cache_write_tokens": 0,
            "cache_miss_tokens": 0,
            "cache_breakdown_calls": 0
        }))
        .expect("fixture deserializes")
    }

    #[test]
    fn envelope_carries_the_required_keys_and_usage() {
        let started = Utc::now();
        let envelope = RunOutput::from_trajectory(
            "session-1",
            Path::new("/tmp/ws"),
            started,
            started,
            "local",
            trajectory_from_json(),
        );
        let value = serde_json::to_value(&envelope).expect("serializes");
        for key in [
            "schema",
            "session_id",
            "run_id",
            "status",
            "final_response",
            "error",
            "started_at",
            "finished_at",
            "usage",
            "trajectory",
        ] {
            assert!(value.get(key).is_some(), "missing envelope key '{key}'");
        }
        assert_eq!(value["schema"], RUN_OUTPUT_SCHEMA);
        assert_eq!(value["status"], "completed");
        assert_eq!(value["final_response"], "done");
        assert_eq!(value["usage"]["total_tokens"], 15);
        assert_eq!(value["trajectory"]["run_id"], "run-1");
        // The serialized trajectory is the real record, re-serializable.
        let round_trip: runtime::agent::TrajectoryRecord =
            serde_json::from_value(value["trajectory"].clone()).expect("trajectory round-trips");
        assert_eq!(round_trip.user_message, "do the thing");
    }

    #[test]
    fn launch_error_envelope_keeps_every_key_present() {
        let started = Utc::now();
        let envelope = RunOutput::launch_error(
            "session-1",
            Path::new("/tmp/ws"),
            Some("pinned"),
            started,
            "all configured providers failed",
        );
        let value = serde_json::to_value(&envelope).expect("serializes");
        assert_eq!(value["schema"], RUN_OUTPUT_SCHEMA);
        assert_eq!(value["status"], "error");
        assert_eq!(value["agent"], "pinned");
        assert_eq!(value["error"], "all configured providers failed");
        assert!(value["run_id"].is_null());
        assert!(value["trajectory"].is_null());
        assert_eq!(value["usage"]["total_tokens"], 0);
    }

    #[test]
    fn only_completed_runs_count_as_success() {
        assert!(run_succeeded("completed"));
        for status in ["cancelled", "llm_error", "max_iterations", "error"] {
            assert!(!run_succeeded(status), "{status} must not read as success");
        }
    }

    #[test]
    fn workspace_must_be_absolute() {
        let error = resolve_workspace(Path::new("relative/path")).unwrap_err();
        assert!(error.to_string().contains("absolute path"));
    }

    #[test]
    fn workspace_is_created_when_missing_and_canonicalized() {
        let dir = tempfile::tempdir().expect("tempdir");
        let workspace = dir.path().join("fresh").join("nested");
        let resolved = resolve_workspace(&workspace).expect("resolves");
        assert!(resolved.is_absolute());
        assert!(resolved.is_dir());
        // Symlink-free temp dirs canonicalize to themselves.
        assert_eq!(resolved, workspace.canonicalize().expect("canonicalize"));
    }
}
