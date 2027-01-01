//! External Pier (Harbor) benchmark execution.
//!
//! `pier:<name>` targets run one `pier run` per benchmark cell. Pier owns the
//! task container, the air-gapped agent network, the verifier, and the reward
//! — this invoker is orchestration only: compose the command, run it bounded
//! by the cell's cancellation token, read the recorded verifier result and
//! usage, and materialize the `oxloop`-kind receipt the benchmark runner
//! scores (the `external_reward` rule reads `metadata.reward`).
//!
//! Measurement honesty: the OxAgent-side run knobs (temperature override,
//! `max_iterations`, tool allowlists, hermetic instruction stripping) do NOT
//! reach inside a foreign harness — the target's configured `args` own the
//! agent configuration. What crossed the boundary is stamped in the receipt
//! metadata so a scorecard can show what actually ran.

use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Instant;

use chrono::Utc;
use config::{PierBenchmarkConfig, PierTargetConfig};
use memory::{FlightReceipt, Store};
use serde::Deserialize;
use shared::error::{Error, Result};
use shared::types::{AgentResponse, ReasoningEffort};

/// One `pier run` outcome, read back from the trial's recorded files.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrialOutcome {
    /// The verifier's reward (`verifier_result.rewards.reward`). `None` when
    /// the trial recorded no verdict — treated as a failure, never a pass.
    pub reward: Option<f64>,
    /// Pier's recorded exception, when the trial died before/without a verdict.
    pub exception: Option<String>,
    pub prompt_tokens: Option<usize>,
    pub completion_tokens: Option<usize>,
    pub total_tokens: Option<usize>,
    /// Tool calls the in-container agent emitted, counted from the run
    /// envelope's structured steps. `None` when no envelope was recorded.
    pub tool_call_count: Option<u64>,
    pub final_response: Option<String>,
}

pub struct PierInvoker {
    config: PierBenchmarkConfig,
    store: Arc<Store>,
}

/// Tool homes a GUI launch cannot see. A macOS launchd environment carries
/// only `/usr/bin:/bin:/usr/sbin:/sbin`, which hides Homebrew
/// (`/opt/homebrew/bin`), Docker Desktop's `docker` shim (`/usr/local/bin`),
/// and uv's default install home (`~/.local/bin`) — so a gateway launched
/// from the desktop app cannot spawn the pier toolchain by bare name, and
/// pier's own `docker` calls fail the same way inside every cell. The
/// launcher's PATH keeps priority over these: an operator's own toolchain
/// dir must win.
fn pier_tool_homes(home: Option<&Path>) -> Vec<PathBuf> {
    let mut homes = vec![
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ];
    if let Some(home) = home {
        homes.push(home.join(".local").join("bin"));
    }
    homes.extend([
        PathBuf::from("/usr/bin"),
        PathBuf::from("/bin"),
        PathBuf::from("/usr/sbin"),
        PathBuf::from("/sbin"),
    ]);
    homes
}

/// The pier child's PATH: the launcher's own entries first (duplicates
/// dropped), then [`pier_tool_homes`]. A `join_paths` failure means an entry
/// carries the path separator itself; fall back to a minimal standard set
/// rather than fail the cell on it.
fn pier_child_path(path_var: Option<&std::ffi::OsStr>, home: Option<&Path>) -> std::ffi::OsString {
    let mut entries: Vec<PathBuf> = Vec::new();
    if let Some(path_var) = path_var {
        entries.extend(std::env::split_paths(path_var));
    }
    entries.extend(pier_tool_homes(home));
    let mut deduped: Vec<PathBuf> = Vec::with_capacity(entries.len());
    for entry in entries {
        if !deduped.contains(&entry) {
            deduped.push(entry);
        }
    }
    std::env::join_paths(&deduped)
        .unwrap_or_else(|_| std::ffi::OsString::from("/usr/local/bin:/usr/bin:/bin"))
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(windows)]
    {
        // CreateProcess runs PATHEXT binaries directly, never extensionless
        // scripts or documents such as `.txt`.
        metadata.is_file()
            && path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(is_windows_executable_extension)
    }
    #[cfg(not(any(unix, windows)))]
    {
        metadata.is_file()
    }
}

#[cfg(windows)]
fn is_windows_executable_extension(extension: &str) -> bool {
    ["exe", "com", "bat", "cmd"]
        .iter()
        .any(|candidate| extension.eq_ignore_ascii_case(candidate))
}

/// Candidate paths to probe for `name` inside `dir`: on Windows a bare name
/// (`uv`) resolves to its PATHEXT binary (`uv.exe`) before the literal name.
fn tool_candidates(dir: &Path, name: &str) -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        if Path::new(name).extension().is_some() {
            return vec![dir.join(name)];
        }
        let mut candidates: Vec<PathBuf> = ["exe", "com", "bat", "cmd"]
            .iter()
            .map(|extension| dir.join(format!("{name}.{extension}")))
            .collect();
        candidates.push(dir.join(name));
        candidates
    }
    #[cfg(not(windows))]
    {
        vec![dir.join(name)]
    }
}

/// Resolve a bare tool name to an absolute path: the launcher's PATH first,
/// then [`pier_tool_homes`]. The error lists every probe, so a missing
/// toolchain is diagnosable from the cell failure alone.
fn resolve_tool_in(
    path_var: Option<&std::ffi::OsStr>,
    home: Option<&Path>,
    name: &str,
) -> Result<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(path_var) = path_var {
        dirs.extend(std::env::split_paths(path_var));
    }
    dirs.extend(pier_tool_homes(home));
    let mut probed: Vec<String> = Vec::new();
    for dir in &dirs {
        for candidate in tool_candidates(dir, name) {
            if is_executable_file(&candidate) {
                return Ok(candidate);
            }
            probed.push(candidate.display().to_string());
        }
    }
    Err(Error::Gateway(format!(
        "cannot find `{name}` on PATH or in the well-known tool homes; probed: {}",
        probed.join(", ")
    )))
}

/// [`resolve_tool_in`] over the real environment.
fn host_tool(name: &str) -> Result<PathBuf> {
    let path_var = std::env::var_os("PATH");
    let home = std::env::var_os("HOME").map(PathBuf::from);
    resolve_tool_in(path_var.as_deref(), home.as_deref(), name)
}

/// The fixed child environment for a harness runner: the family-neutral
/// baseline (`shared::child_env`) plus what `uv` legitimately needs to
/// resolve a project and its package cache. Arbitrary host variables are
/// deliberately **not** forwarded — this path already routes the target's
/// credential through a 0600 `--env-file` so that no secret rides the
/// process environment, and plain inheritance would quietly undo that.
/// Anything else an operator needs is declared on the pier target's own
/// `env` map, which is applied after this.
fn apply_harness_child_env(command: &mut tokio::process::Command) {
    let path_var = std::env::var_os("PATH");
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    apply_harness_child_env_with(command, path_var.as_deref(), home.as_deref());
}

fn apply_harness_child_env_with(
    command: &mut tokio::process::Command,
    path_var: Option<&std::ffi::OsStr>,
    home: Option<&Path>,
) {
    let home = home.map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let tmpdir = std::env::var_os("TMPDIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    command
        .env("PATH", pier_child_path(path_var, Some(&home)))
        // The real home: `uv` resolves its package cache under it, and a
        // scratch home would re-download the world on every cell.
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("TMPDIR", &tmpdir)
        .env("TEMP", &tmpdir)
        .env("TMP", &tmpdir);
    shared::child_env::apply_child_env_baseline(|key, value| {
        command.env(key, value);
    });
    // An install behind a proxy, a private CA, or a private package index
    // needs these by name. Everything else is the target's `env` map.
    const NETWORK_AND_CERT_VARS: &[&str] = &[
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "NO_PROXY",
        "http_proxy",
        "https_proxy",
        "no_proxy",
    ];
    for key in NETWORK_AND_CERT_VARS {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    for (key, value) in std::env::vars_os() {
        if key.to_str().is_some_and(|name| name.starts_with("UV_")) {
            command.env(key, value);
        }
    }
}

impl PierInvoker {
    pub fn new(config: PierBenchmarkConfig, store: Arc<Store>) -> Self {
        Self { config, store }
    }

    /// Resolve `pier:<name>` to its configured target. The dispatcher only
    /// routes prefixed ids here, but the suffix can still be unknown — an
    /// operator removed the target between queueing and execution.
    fn resolve_target<'a>(&'a self, requested: &'a str) -> Result<(&'a str, &'a PierTargetConfig)> {
        let name = requested.strip_prefix("pier:").ok_or_else(|| {
            Error::Gateway(format!(
                "internal: pier invoker received non-pier target '{requested}'"
            ))
        })?;
        let target = self.config.targets.get(name).ok_or_else(|| {
            Error::Gateway(format!(
                "pier target '{requested}' is no longer configured under \
                 [benchmark.pier.targets]"
            ))
        })?;
        Ok((name, target))
    }

    /// Resolve a task's fixture_ref into its Harbor task directory. Bare
    /// names (legacy imports) resolve against the default `dataset` root;
    /// `<benchmark_id>/<task-dir>` names resolve through
    /// `[benchmark.pier.datasets]`. An unknown prefix is a loud error, never
    /// a silent fallback to the default root — that could execute a
    /// same-named directory from the wrong dataset.
    fn resolve_task_dir(&self, task_ref: &str) -> Result<PathBuf> {
        match task_ref.split_once('/') {
            Some((dataset_id, task_dir)) => {
                let root = self.config.datasets.get(dataset_id).ok_or_else(|| {
                    Error::Gateway(format!(
                        "pier task '{task_ref}' names dataset '{dataset_id}', which is not \
                         configured under [benchmark.pier.datasets]"
                    ))
                })?;
                Ok(root.join(task_dir))
            }
            None => Ok(self.config.dataset.join(task_ref)),
        }
    }

    /// The run-level reasoning override wins over the target's configured pin:
    /// strip any existing `--ak reasoning_effort=…` pair and append the override,
    /// so the harness sees exactly one pin and the launch pick is the one that
    /// ships. `None` leaves the configured args untouched — a target with no pin
    /// keeps the adapter's minted-provider default behavior.
    fn target_with_reasoning(
        target: &PierTargetConfig,
        reasoning_effort_override: Option<&str>,
    ) -> Result<PierTargetConfig> {
        let Some(effort) = reasoning_effort_override else {
            return Ok(target.clone());
        };
        let parsed = ReasoningEffort::parse(effort).ok_or_else(|| {
            Error::Gateway(format!(
                "reasoning_effort '{effort}' is not one of \
                 off|minimal|low|medium|high|max"
            ))
        })?;
        let mut args: Vec<String> = Vec::with_capacity(target.args.len() + 2);
        let mut iter = target.args.iter();
        while let Some(arg) = iter.next() {
            if arg == "--ak" {
                match iter.next() {
                    // The override replaces a configured pin pair in place.
                    Some(value) if value.starts_with("reasoning_effort=") => continue,
                    Some(value) => args.push(value.clone()),
                    None => args.push(arg.clone()),
                }
            }
            args.push(arg.clone());
        }
        args.push("--ak".to_string());
        args.push(format!("reasoning_effort={}", parsed.as_str()));
        Ok(PierTargetConfig {
            model: target.model.clone(),
            args,
            env: target.env.clone(),
        })
    }

    fn build_command(
        &self,
        task_dir: &Path,
        job_name: &str,
        env_file: &Path,
        target: &PierTargetConfig,
    ) -> Result<tokio::process::Command> {
        // Bare-name program lookup consults the launcher's PATH; a
        // desktop-launched gateway carries the stripped macOS launcher PATH,
        // so resolve the absolute path once here instead.
        let uv = host_tool("uv")?;
        self.build_command_with(&uv, task_dir, job_name, env_file, target)
    }

    fn build_command_with(
        &self,
        uv: &Path,
        task_dir: &Path,
        job_name: &str,
        env_file: &Path,
        target: &PierTargetConfig,
    ) -> Result<tokio::process::Command> {
        let mut command = tokio::process::Command::new(uv);
        command
            .env_clear()
            .args(["run", "--project"])
            .arg(&self.config.project)
            .arg("pier")
            .arg("run")
            .arg("-p")
            .arg(task_dir)
            .arg("-e")
            .arg("docker")
            .arg("--job-name")
            .arg(job_name)
            .arg("--env-file")
            .arg(env_file)
            .args(&target.args)
            .current_dir(&self.config.runs_dir)
            .kill_on_drop(true)
            .stdin(Stdio::null());
        apply_harness_child_env(&mut command);
        if !self.config.pythonpath.as_os_str().is_empty() {
            command.env("PYTHONPATH", &self.config.pythonpath);
        }
        for (key, value) in &target.env {
            command.env(key, value);
        }
        Ok(command)
    }

    /// Resolve the configured key into the env file Pier hands its agents.
    /// The file always exists (empty when no `api_key_ref` is configured) so
    /// the command shape is stable; a target whose credentials ride its own
    /// `env` needs nothing in it.
    fn write_env_file(&self) -> Result<PathBuf> {
        let mut contents = String::new();
        if let Some(api_key_ref) = self.config.api_key_ref.as_deref() {
            let Some(api_key) =
                llm_providers::resolve_secret_ref(Some(api_key_ref)).map_err(|error| {
                    Error::Gateway(format!(
                        "pier api_key_ref '{api_key_ref}' failed to resolve: {error}"
                    ))
                })?
            else {
                return Err(Error::Gateway(format!(
                    "pier api_key_ref '{api_key_ref}' resolved to nothing"
                )));
            };
            contents = format!("{}={api_key}\n", self.config.api_key_env);
        }
        let path = self.config.runs_dir.join(".pierbench.env");
        std::fs::write(&path, contents).map_err(|error| {
            Error::Gateway(format!(
                "failed to write pier env file {}: {error}",
                path.display()
            ))
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(path)
    }

    async fn prune_task_image(&self, task_dir: &Path) {
        if !self.config.prune_images {
            return;
        }
        let Some(image) = read_task_image(task_dir) else {
            return;
        };
        run_docker_cleanup(&["rmi", &image], &format!("rmi {image}")).await;
        run_docker_cleanup(&["image", "prune", "-f"], "image prune").await;
    }
}

/// Upper bound on one post-cell image cleanup. `docker image prune -f` on a
/// machine carrying many benchmark images is legitimately slow, so this is
/// sized for the work rather than for a probe: the failure it guards is a
/// wedged daemon or a stalled pull, which otherwise holds the cell's cleanup
/// open with no error and no kill.
const IMAGE_PRUNE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

/// Run one best-effort `docker` cleanup, bounded and observable. The outcome
/// is logged rather than discarded: a prune that silently failed is a disk
/// that silently fills, and the next cell pays for it.
async fn run_docker_cleanup(args: &[&str], what: &str) {
    let Ok(program) = host_tool("docker") else {
        tracing::warn!(
            what,
            "docker not found on PATH or in the well-known tool homes; skipping image cleanup"
        );
        return;
    };
    run_docker_cleanup_with_timeout(&program.to_string_lossy(), args, what, IMAGE_PRUNE_TIMEOUT)
        .await;
}

/// [`run_docker_cleanup`] with an explicit bound, so the timeout test can
/// prove the bound fires without waiting out the production figure.
async fn run_docker_cleanup_with_timeout(
    program: &str,
    args: &[&str],
    what: &str,
    timeout: std::time::Duration,
) {
    let finished = tokio::time::timeout(
        timeout,
        tokio::process::Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await;
    match finished {
        Ok(Ok(result)) if result.status.success() => {
            tracing::debug!(what, "docker cleanup finished");
        }
        Ok(Ok(result)) => {
            tracing::warn!(
                what,
                status = ?result.status,
                "docker cleanup failed; images may accumulate"
            );
        }
        Ok(Err(error)) => {
            tracing::warn!(
                what,
                %error,
                "docker cleanup could not spawn; images may accumulate"
            );
        }
        Err(_) => {
            tracing::warn!(
                what,
                timeout_secs = timeout.as_secs(),
                "docker cleanup timed out (child killed); images may accumulate"
            );
        }
    }
}

#[async_trait::async_trait]
impl benchmarks::BenchmarkAgentInvoker for PierInvoker {
    async fn process_benchmark_message(
        &self,
        session_id: String,
        _user_message: &str,
        task_ref: Option<&str>,
        _channel: &str,
        _user_id: Option<&str>,
        requested: Option<&str>,
        _allowed_tools: &[String],
        _allowed_skills: &[String],
        _additional_write_roots: &[String],
        _harness_features: &[String],
        _hermetic_instructions: bool,
        _command_policy: &shared::command_policy::CommandPolicy,
        _network_policy: shared::command_policy::NetworkPolicy,
        _temperature_override: Option<f32>,
        _max_iterations: Option<i64>,
        _turn_text_char_cap: Option<usize>,
        reasoning_effort_override: Option<&str>,
        _builtin_tool_names: &[&'static str],
        _attachments: &[shared::types::MessageAttachment],
        _allow_tools_on_image_turns: bool,
        cancellation: tokio_util::sync::CancellationToken,
    ) -> Result<(Option<String>, AgentResponse)> {
        let requested = requested.ok_or_else(|| {
            Error::Gateway("internal: pier invoker received no target id".to_string())
        })?;
        let (_name, target) = self.resolve_target(requested)?;
        let target = Self::target_with_reasoning(target, reasoning_effort_override)?;
        let task_ref = task_ref.ok_or_else(|| {
            Error::Gateway(
                "pier target requires the task's fixture_ref (the Harbor task directory)"
                    .to_string(),
            )
        })?;
        let task_dir = self.resolve_task_dir(task_ref)?;
        if !task_dir.is_dir() {
            return Err(Error::Gateway(format!(
                "pier task directory {} does not exist",
                task_dir.display()
            )));
        }

        std::fs::create_dir_all(&self.config.runs_dir).map_err(|error| {
            Error::Gateway(format!(
                "failed to create pier runs dir {}: {error}",
                self.config.runs_dir.display()
            ))
        })?;
        let env_file = self.write_env_file()?;

        // Pier writes trials under jobs/<job-name>/; keep the name
        // filesystem-safe (the cell session id is colon-structured).
        let job_name = session_id.replace(':', "-");
        let job_dir = self.config.runs_dir.join("jobs").join(&job_name);
        let _ = std::fs::remove_dir_all(&job_dir);
        std::fs::create_dir_all(&job_dir).map_err(|error| {
            Error::Gateway(format!(
                "failed to create pier job dir {}: {error}",
                job_dir.display()
            ))
        })?;

        let mut command = self.build_command(&task_dir, &job_name, &env_file, &target)?;
        // The trial files are the record; keep only the process's own noise,
        // next to the trial, for failure forensics.
        let process_log =
            std::fs::File::create(job_dir.join("pier-process.log")).map_err(|error| {
                Error::Gateway(format!(
                    "failed to create pier process log in {}: {error}",
                    job_dir.display()
                ))
            })?;
        command
            .stdout(Stdio::from(process_log.try_clone().map_err(|error| {
                Error::Gateway(format!("failed to clone pier log handle: {error}"))
            })?))
            .stderr(Stdio::from(process_log));

        let started = Instant::now();
        let started_at = Utc::now();
        let mut child = command.spawn().map_err(|error| {
            Error::Gateway(format!(
                "failed to spawn pier (`uv run ... pier run`): {error}"
            ))
        })?;
        let status = tokio::select! {
            status = child.wait() => status
                .map_err(|error| Error::Gateway(format!("pier process failed: {error}")))?,
            _ = cancellation.cancelled() => {
                let _ = child.kill().await;
                return Err(Error::Gateway("pier trial cancelled".to_string()));
            }
        };
        if !status.success() {
            self.prune_task_image(&task_dir).await;
            let log_path = job_dir.join("pier-process.log");
            return Err(Error::Gateway(format!(
                "pier exited with {status} (process log: {}){}",
                log_path.display(),
                process_log_diagnostic(&log_path)
            )));
        }

        let trial_dir = find_trial_dir(&job_dir).ok_or_else(|| {
            let log_path = job_dir.join("pier-process.log");
            Error::Gateway(format!(
                "pier reported success but recorded no trial under {}{}",
                job_dir.display(),
                process_log_diagnostic(&log_path)
            ))
        })?;
        let outcome = read_trial_outcome(&trial_dir);
        self.prune_task_image(&task_dir).await;

        let duration_ms = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
        let finished_at = Utc::now();
        let reward = outcome.reward;
        let completed = reward.is_some();
        let prompt_tokens = outcome.prompt_tokens.unwrap_or(0);
        let completion_tokens = outcome.completion_tokens.unwrap_or(0);
        let total_tokens = outcome.total_tokens.unwrap_or(0);
        let total_tool_calls = outcome.tool_call_count.unwrap_or(0) as usize;
        let final_response = outcome.final_response;
        let error = outcome.exception;

        let receipt = FlightReceipt {
            receipt_id: format!("pier:{session_id}"),
            // The runner's scoring fetch is keyed on this kind — the same
            // query every in-process cell satisfies.
            kind: "oxloop".to_string(),
            run_id: run_id_from_session(&session_id).unwrap_or_else(|| session_id.clone()),
            session_id: session_id.clone(),
            thread_id: session_id.clone(),
            route_mode: None,
            requested_agent: Some(requested.to_string()),
            selected_agent: Some(requested.to_string()),
            status: if completed { "completed" } else { "failed" }.to_string(),
            outcome_reason: None,
            channel: Some("benchmark".to_string()),
            user_id: Some("benchmark".to_string()),
            model: Some(target.model.clone()),
            trigger: None,
            workspace_path: None,
            branch_name: None,
            base_revision: None,
            head_revision: None,
            started_at: Some(started_at),
            finished_at: Some(finished_at),
            duration_ms: Some(duration_ms),
            total_tool_calls,
            verification_count: 0,
            verification_failed_count: 0,
            approval_count: 0,
            approval_denied_count: 0,
            changed_file_count: 0,
            changes_diff: None,
            final_response: final_response.clone(),
            final_reasoning: None,
            error: error.clone(),
            summary: None,
            prompt_tokens,
            completion_tokens,
            total_tokens,
            metadata: serde_json::json!({
                "engine": "pier",
                "reward": reward,
                "pier_target": requested,
                "pier_job": job_name,
                "sampling": "configured-by-target",
            }),
            created_at: started_at,
            updated_at: finished_at,
            tool_calls: Vec::new(),
            command_approvals: Vec::new(),
            verifications: Vec::new(),
            files: Vec::new(),
            events: Vec::new(),
            skills: Vec::new(),
        };
        self.store
            .upsert_flight_receipt(receipt)
            .await
            .map_err(|error| {
                Error::Gateway(format!("failed to persist pier trial receipt: {error}"))
            })?;

        let content = final_response.unwrap_or_else(|| match reward {
            Some(reward) => format!("Pier trial finished with reward {reward}."),
            None => "Pier trial finished without a verifier reward.".to_string(),
        });
        Ok((
            Some(requested.to_string()),
            AgentResponse {
                content,
                tool_calls: None,
                tokens_used: (total_tokens > 0).then_some(total_tokens),
                reasoning_content: None,
                files_changed: None,
                commits: None,
                budget_unverified_suites: None,
            },
        ))
    }
}

/// The run id embedded in a benchmark cell session id
/// (`benchmark-task:<run_id>:<target>:<task>[:<sample>]`).
fn run_id_from_session(session_id: &str) -> Option<String> {
    session_id.split(':').nth(1).map(str::to_string)
}

/// The single trial directory Pier records under `jobs/<job-name>/`.
fn find_trial_dir(job_dir: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(job_dir).ok()?;
    entries
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.path())
        .find(|dir| dir.join("result.json").is_file())
}

#[derive(Deserialize)]
struct TrialResultFile {
    verifier_result: Option<TrialVerifierResult>,
    #[serde(default)]
    exception_info: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct TrialVerifierResult {
    #[serde(default)]
    rewards: Option<TrialRewards>,
}

#[derive(Deserialize)]
struct TrialRewards {
    #[serde(default)]
    reward: Option<f64>,
}

#[derive(Deserialize)]
struct TrialTrajectory {
    #[serde(default)]
    steps: Vec<TrialStep>,
    #[serde(default)]
    final_metrics: Option<TrialFinalMetrics>,
}

#[derive(Deserialize)]
struct TrialStep {
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Deserialize)]
struct TrialFinalMetrics {
    #[serde(default)]
    total_prompt_tokens: Option<usize>,
    #[serde(default)]
    total_completion_tokens: Option<usize>,
    #[serde(default)]
    total_tokens: Option<usize>,
}

/// The headless-run envelope the adapter collects into `agent/`; only the
/// structured tool-call steps and the authoritative token total are read.
#[derive(Deserialize)]
struct TrialEnvelope {
    trajectory: Option<TrialEnvelopeTrajectory>,
}

#[derive(Deserialize)]
struct TrialEnvelopeTrajectory {
    #[serde(default)]
    steps: Vec<TrialEnvelopeStep>,
    #[serde(default)]
    total_tokens: Option<usize>,
}

#[derive(Deserialize)]
struct TrialEnvelopeStep {
    #[serde(default)]
    tool_calls: Option<Vec<serde_json::Value>>,
}

#[derive(Deserialize, Default)]
struct HarborTaskToml {
    #[serde(default)]
    environment: Option<HarborEnvironment>,
}

#[derive(Deserialize)]
struct HarborEnvironment {
    #[serde(default)]
    docker_image: Option<String>,
}

/// Read the trial's `result.json` verdict + the trajectory's usage/final
/// message. Both reads are best-effort: a malformed trajectory leaves usage
/// unknown without touching the reward.
pub fn read_trial_outcome(trial_dir: &Path) -> TrialOutcome {
    let mut outcome = TrialOutcome::default();
    if let Ok(raw) = std::fs::read_to_string(trial_dir.join("result.json")) {
        if let Ok(parsed) = serde_json::from_str::<TrialResultFile>(&raw) {
            outcome.reward = parsed
                .verifier_result
                .and_then(|verifier| verifier.rewards)
                .and_then(|rewards| rewards.reward);
            outcome.exception = parsed.exception_info.and_then(|info| {
                // Pier records structured exceptions; the message field is
                // the human-readable half when present.
                info.get("message")
                    .and_then(|message| message.as_str())
                    .map(str::to_string)
                    .or_else(|| info.as_str().map(str::to_string))
            });
        }
    }
    if let Ok(raw) = std::fs::read_to_string(trial_dir.join("agent").join("trajectory.json")) {
        if let Ok(trajectory) = serde_json::from_str::<TrialTrajectory>(&raw) {
            outcome.final_response = trajectory
                .steps
                .iter()
                .rev()
                .find(|step| step.source.as_deref() == Some("agent"))
                .and_then(|step| step.message.clone());
            if let Some(metrics) = trajectory.final_metrics {
                outcome.prompt_tokens = metrics.total_prompt_tokens;
                outcome.completion_tokens = metrics.total_completion_tokens;
                outcome.total_tokens = metrics.total_tokens;
            }
        }
    }
    // The envelope is OxAgent's own headless-run artifact (`oxagent run
    // --output`): its steps carry the structured tool calls the standalone
    // trajectory renders as prose, and its trajectory block carries the
    // authoritative token total. Written for completed and terminated runs
    // alike; best-effort like every read here.
    if let Ok(raw) = std::fs::read_to_string(trial_dir.join("agent").join("oxagent-run.json")) {
        if let Ok(parsed) = serde_json::from_str::<TrialEnvelope>(&raw) {
            if let Some(trajectory) = parsed.trajectory {
                outcome.tool_call_count = Some(
                    trajectory
                        .steps
                        .iter()
                        .map(|step| step.tool_calls.as_ref().map(Vec::len).unwrap_or(0) as u64)
                        .sum(),
                );
                if trajectory.total_tokens.is_some() {
                    outcome.total_tokens = trajectory.total_tokens;
                }
            }
        }
    }
    // Pier's own final_metrics omits the total; prompt + completion is what
    // the provider reported for those two legs, so sum it rather than
    // recording a zero that reads as "no usage".
    if outcome.total_tokens.is_none() {
        outcome.total_tokens = match (outcome.prompt_tokens, outcome.completion_tokens) {
            (Some(prompt), Some(completion)) => Some(prompt + completion),
            _ => None,
        };
    }
    outcome
}

/// The harness's own last words, as one line: a bounded tail of the
/// process log the invoker keeps next to the trial. A blocked cell's
/// reason then says what the harness said ("docker inspect returned 1")
/// instead of pointing at a file in a scratch directory the operator has to
/// open by hand — the reason is the one thing the report, the scorecard
/// and the database carry.
fn process_log_diagnostic(path: &Path) -> String {
    const MAX_BYTES: u64 = 2_000;
    const MAX_CHARS: usize = 400;
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let Ok(len) = file.metadata().map(|meta| meta.len()) else {
        return String::new();
    };
    let start = len.saturating_sub(MAX_BYTES);
    if file.seek(std::io::SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut buffer = Vec::new();
    if file.read_to_end(&mut buffer).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&buffer);
    // A tail that starts mid-line opens with half a line; the harness's
    // message is the last complete line, not that fragment.
    let text = if start > 0 {
        match text.find('\n') {
            Some(index) => &text[index + 1..],
            None => "",
        }
    } else {
        &text
    };
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return String::new();
    }
    // The last words are the informative ones.
    let tail: String = collapsed
        .chars()
        .rev()
        .take(MAX_CHARS)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    format!("; harness output: {tail}")
}

/// The task container's image, for post-cell pruning.
fn read_task_image(task_dir: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(task_dir.join("task.toml")).ok()?;
    let parsed: HarborTaskToml = toml::from_str(&raw).ok()?;
    parsed.environment?.docker_image
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// A blocked cell's reason must carry the harness's own words: the
    /// operator's biggest dead zone reads "pier exited with exit status: 1
    /// (process log: …)" and nothing else, while the blocker ("docker
    /// inspect returned 1") sits in the log.
    #[test]
    fn a_blocked_cell_carries_the_harnesss_own_words() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("pier-process.log");
        std::fs::write(
            &log,
            "Skipping image OS validation for public.ecr.aws/swe-bench: docker inspect returned 1\n",
        )
        .unwrap();
        let diagnostic = process_log_diagnostic(&log);
        assert!(
            diagnostic.contains("docker inspect returned 1"),
            "the blocker must survive: {diagnostic}"
        );
        assert!(
            diagnostic.starts_with("; harness output: "),
            "the diagnostic rides the reason: {diagnostic}"
        );
    }

    /// The diagnostic is one bounded line: a reason is read in a table cell
    /// and stored in a column, and the last words are the informative ones.
    #[test]
    fn the_diagnostic_is_one_bounded_line() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("pier-process.log");
        let noise = "x".repeat(50_000);
        std::fs::write(&log, format!("{noise}\nlast line wins\n")).unwrap();
        let diagnostic = process_log_diagnostic(&log);
        assert!(
            diagnostic.len() < 1_000,
            "the diagnostic must stay short: {}",
            diagnostic.len()
        );
        assert!(
            diagnostic.contains("last line wins"),
            "the tail's last words are the ones that matter: {diagnostic}"
        );
        assert!(
            !diagnostic.contains('\n'),
            "the reason stays one line: {diagnostic}"
        );
    }

    /// No log, no diagnostic — the reason falls back to what it said
    /// before, never to a guess.
    #[test]
    fn a_missing_log_adds_nothing_to_the_reason() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(process_log_diagnostic(&dir.path().join("absent.log")), "");
    }

    /// The cleanup probes are awaited after every cell, so a wedged docker
    /// daemon must not hold a cell's cleanup open: the bound has to fire near
    /// itself. `sleep` stands in for the daemon that never answers.
    #[tokio::test]
    async fn a_cleanup_probe_that_never_finishes_is_killed_at_its_bound() {
        let started = std::time::Instant::now();
        run_docker_cleanup_with_timeout(
            "/bin/sleep",
            &["5"],
            "sleep",
            std::time::Duration::from_secs(1),
        )
        .await;
        let elapsed = started.elapsed();

        assert!(
            elapsed < std::time::Duration::from_secs(3),
            "the bound must fire near 1s, not wait out the 5s sleep (took {elapsed:?})"
        );
    }

    /// The happy path must stay fast and silent — and a failing probe must
    /// return rather than propagate, since cleanup is best-effort by
    /// contract: a prune that failed is logged, not turned into a cell
    /// failure.
    #[tokio::test]
    async fn a_cleanup_probe_reports_its_outcome_without_failing_the_cell() {
        let started = std::time::Instant::now();
        run_docker_cleanup_with_timeout(
            "/bin/echo",
            &["pruned"],
            "echo",
            std::time::Duration::from_secs(30),
        )
        .await;
        run_docker_cleanup_with_timeout(
            "/bin/false",
            &[],
            "false",
            std::time::Duration::from_secs(30),
        )
        .await;
        run_docker_cleanup_with_timeout(
            "/nonexistent/docker",
            &[],
            "missing",
            std::time::Duration::from_secs(30),
        )
        .await;
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "none of the three outcomes may block the caller"
        );
    }

    /// The harness child is a fixed allowlist over `env_clear`, like every
    /// other child family: the baseline lands, the machine facts `uv` needs
    /// are carried by name, and an arbitrary host variable — an exported
    /// API key is the case that matters — does not ride along.
    #[test]
    fn the_harness_child_gets_the_shared_baseline_and_not_the_host_env() {
        let mut command = tokio::process::Command::new("uv");
        command.env_clear();
        apply_harness_child_env(&mut command);
        let composed: BTreeMap<String, String> = command
            .as_std()
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value
                        .map(|value| value.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                )
            })
            .collect();

        // The family-neutral baseline, from the one authority.
        assert_eq!(
            composed.get("LANG").map(String::as_str),
            Some("en_US.UTF-8")
        );
        assert_eq!(
            composed.get("LC_ALL").map(String::as_str),
            Some("en_US.UTF-8")
        );
        assert_eq!(composed.get("TERM").map(String::as_str), Some("dumb"));
        assert_eq!(composed.get("NO_COLOR").map(String::as_str), Some("1"));

        // This family's delta: uv needs the real home for its package
        // cache, and Windows spells the temp dir three ways.
        assert!(composed.contains_key("PATH"));
        assert!(composed.contains_key("HOME"));
        assert_eq!(composed.get("TMPDIR"), composed.get("TEMP"));
        assert_eq!(composed.get("TMPDIR"), composed.get("TMP"));

        // The point of the allowlist: nothing arbitrary is forwarded.
        assert!(
            !composed.contains_key("OXAGENT_SANDBOX"),
            "the harness runner is not sandboxed, so it must not claim to be"
        );
        assert!(
            composed.keys().all(|key| {
                key == "PATH"
                    || key == "HOME"
                    || key == "USERPROFILE"
                    || key.starts_with("TMP")
                    || key == "TEMP"
                    || key == "LANG"
                    || key == "LC_ALL"
                    || key == "TERM"
                    || key == "NO_COLOR"
                    || key == "USER"
                    || key == "LOGNAME"
                    || key == "USERNAME"
                    || matches!(
                        key.as_str(),
                        "HTTP_PROXY"
                            | "HTTPS_PROXY"
                            | "NO_PROXY"
                            | "http_proxy"
                            | "https_proxy"
                            | "no_proxy"
                            | "SSL_CERT_FILE"
                            | "SSL_CERT_DIR"
                    )
                    || key.starts_with("UV_")
            }),
            "an unlisted variable reached the harness child: {:?}",
            composed.keys().collect::<Vec<_>>()
        );
    }

    async fn test_store() -> Arc<Store> {
        Arc::new(Store::from(
            memory::Memory::load_persistent(
                tempfile::tempdir().unwrap().path().join("pier-test.db"),
            )
            .await
            .unwrap(),
        ))
    }

    fn test_config() -> PierBenchmarkConfig {
        PierBenchmarkConfig {
            project: PathBuf::from("/pier"),
            runs_dir: PathBuf::from("/runs"),
            targets: [(
                "oxagent".to_string(),
                PierTargetConfig {
                    model: "deepseek/deepseek-v4.1-flash".to_string(),
                    args: vec!["--agent".to_string(), "mini-swe-agent".to_string()],
                    env: BTreeMap::new(),
                },
            )]
            .into_iter()
            .collect(),
            ..PierBenchmarkConfig::default()
        }
    }

    fn write_trial(trial_dir: &Path, result: &str, trajectory: Option<&str>) {
        std::fs::create_dir_all(trial_dir.join("agent")).unwrap();
        std::fs::write(trial_dir.join("result.json"), result).unwrap();
        if let Some(trajectory) = trajectory {
            std::fs::write(trial_dir.join("agent").join("trajectory.json"), trajectory).unwrap();
        }
    }

    #[test]
    fn read_trial_extracts_reward_exception_and_usage() {
        let dir = tempfile::tempdir().unwrap();
        write_trial(
            dir.path(),
            r#"{"verifier_result":{"rewards":{"reward":1.0}},"exception_info":null}"#,
            Some(
                r#"{"steps":[
                    {"step_id":1,"source":"user","message":"task"},
                    {"step_id":2,"source":"agent","message":"done, tests pass"}],
                  "final_metrics":{"total_prompt_tokens":100,
                                   "total_completion_tokens":40,
                                   "total_tokens":140}}"#,
            ),
        );
        let outcome = read_trial_outcome(dir.path());
        assert_eq!(outcome.reward, Some(1.0));
        assert_eq!(outcome.exception, None);
        assert_eq!(outcome.final_response.as_deref(), Some("done, tests pass"));
        assert_eq!(outcome.prompt_tokens, Some(100));
        assert_eq!(outcome.total_tokens, Some(140));
    }

    #[test]
    fn read_trial_survives_missing_trajectory_and_no_verdict() {
        let dir = tempfile::tempdir().unwrap();
        write_trial(
            dir.path(),
            r#"{"exception_info":{"message":"agent timeout"}}"#,
            None,
        );
        let outcome = read_trial_outcome(dir.path());
        assert_eq!(outcome.reward, None);
        assert_eq!(outcome.exception.as_deref(), Some("agent timeout"));
        assert_eq!(outcome.final_response, None);
        assert_eq!(outcome.total_tokens, None);
    }

    #[test]
    fn read_trial_parses_the_envelope_tool_calls_and_token_total() {
        let dir = tempfile::tempdir().unwrap();
        write_trial(
            dir.path(),
            r#"{"verifier_result":{"rewards":{"reward":1.0}}}"#,
            // Pier's final_metrics carries no total — the envelope must
            // supply it, plus the tool calls the standalone trajectory
            // renders as prose.
            Some(
                r#"{"steps":[{"step_id":1,"source":"agent","message":"editing"}],
                   "final_metrics":{"total_prompt_tokens":1000,
                                    "total_completion_tokens":200}}"#,
            ),
        );
        let agent = dir.path().join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        std::fs::write(
            agent.join("oxagent-run.json"),
            r#"{"schema":7,"status":"completed",
                "trajectory":{"total_tokens":1200,"steps":[
                    {"finish_reason":"tool_calls","tool_calls":[{"id":"a"},{"id":"b"}]},
                    {"finish_reason":"stop","tool_calls":[]},
                    {"finish_reason":"tool_calls","tool_calls":[{"id":"c"}]}]}}"#,
        )
        .unwrap();
        let outcome = read_trial_outcome(dir.path());
        assert_eq!(outcome.tool_call_count, Some(3));
        // The envelope's authoritative total wins over the sum fallback.
        assert_eq!(outcome.total_tokens, Some(1200));
        assert_eq!(outcome.prompt_tokens, Some(1000));
    }

    #[test]
    fn read_trial_falls_back_to_summed_tokens_without_an_envelope() {
        let dir = tempfile::tempdir().unwrap();
        write_trial(
            dir.path(),
            "{}",
            Some(
                r#"{"steps":[],"final_metrics":{"total_prompt_tokens":300,
                                   "total_completion_tokens":40}}"#,
            ),
        );
        let outcome = read_trial_outcome(dir.path());
        assert_eq!(outcome.prompt_tokens, Some(300));
        assert_eq!(outcome.total_tokens, Some(340));
        assert_eq!(outcome.tool_call_count, None);
    }

    #[test]
    fn find_trial_dir_requires_result_json() {
        let dir = tempfile::tempdir().unwrap();
        let job = dir.path().join("jobs").join("j1");
        std::fs::create_dir_all(job.join("empty-trial")).unwrap();
        assert_eq!(find_trial_dir(&job), None);
        let trial = job.join("trial-1");
        write_trial(&trial, "{}", None);
        assert_eq!(find_trial_dir(&job), Some(trial));
    }

    #[test]
    fn run_id_is_the_second_session_segment() {
        assert_eq!(
            run_id_from_session("benchmark-task:abc-123:0:1:s2"),
            Some("abc-123".to_string())
        );
        assert_eq!(run_id_from_session("no-segments"), None);
    }

    #[test]
    fn task_image_read_from_harbor_toml() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("task.toml"),
            "[metadata]\ntask_id = \"t\"\n\n[environment]\ndocker_image = \"public.ecr.aws/x:v1\"\n",
        )
        .unwrap();
        assert_eq!(
            read_task_image(dir.path()),
            Some("public.ecr.aws/x:v1".to_string())
        );
        assert_eq!(read_task_image(&dir.path().join("missing")), None);
    }

    #[tokio::test]
    async fn resolve_target_rejects_unknown_and_non_pier_ids() {
        let invoker = PierInvoker {
            config: test_config(),
            // The store is never touched by target resolution.
            store: test_store().await,
        };
        assert_eq!(invoker.resolve_target("pier:oxagent").unwrap().0, "oxagent");
        assert!(invoker.resolve_target("pier:gone").is_err());
        assert!(invoker.resolve_target("or_small_grug").is_err());
    }

    #[tokio::test]
    async fn task_dir_resolves_named_dataset_and_legacy_bare_refs() {
        let mut config = test_config();
        config.dataset = PathBuf::from("/ds");
        config
            .datasets
            .insert("terminal-bench-21".to_string(), PathBuf::from("/tb/tasks"));
        let invoker = PierInvoker {
            config,
            store: test_store().await,
        };
        assert_eq!(
            invoker
                .resolve_task_dir("terminal-bench-21/fix-git")
                .unwrap(),
            PathBuf::from("/tb/tasks/fix-git")
        );
        assert_eq!(
            invoker.resolve_task_dir("legacy-task").unwrap(),
            PathBuf::from("/ds/legacy-task")
        );
        let missing = invoker
            .resolve_task_dir("not-configured/task")
            .unwrap_err()
            .to_string();
        assert!(missing.contains("not configured under [benchmark.pier.datasets]"));
    }

    #[tokio::test]
    async fn build_command_carries_common_and_target_args() {
        let mut config = test_config();
        config.pythonpath = PathBuf::from("/repo/scripts/pier");
        let mut env = BTreeMap::new();
        env.insert("PIER_EXTRA".to_string(), "1".to_string());
        let target = PierTargetConfig {
            model: "m".to_string(),
            args: vec![
                "--agent".to_string(),
                "mini-swe-agent".to_string(),
                "-m".to_string(),
                "openrouter/deepseek/deepseek-v4.1-flash".to_string(),
            ],
            env,
        };
        let invoker = PierInvoker {
            config,
            store: test_store().await,
        };
        let command = invoker
            .build_command_with(
                Path::new("uv"),
                Path::new("/ds/task-a"),
                "job-1",
                Path::new("/runs/.pierbench.env"),
                &target,
            )
            .unwrap();
        let std_command = command.as_std();
        assert!(std_command
            .get_args()
            .any(|arg| arg == "run" || arg == "pier"));
        let program = std_command.get_program().to_string_lossy().to_string();
        assert_eq!(program, "uv");
        let args: Vec<String> = std_command
            .get_args()
            .map(|arg| arg.to_string_lossy().to_string())
            .collect();
        let text = args.join(" ");
        assert!(text.contains("--project /pier"));
        assert!(text.contains("run -p /ds/task-a"));
        assert!(text.contains("--job-name job-1"));
        assert!(text.contains("--env-file /runs/.pierbench.env"));
        assert!(text.contains("--agent mini-swe-agent"));
        assert!(text.contains("-m openrouter/deepseek/deepseek-v4.1-flash"));
        assert!(std_command.get_envs().any(|(key, value)| {
            key == "PYTHONPATH" && value.is_some_and(|value| value == "/repo/scripts/pier")
        }));
        assert!(std_command.get_envs().any(|(key, value)| {
            key == "PIER_EXTRA" && value.is_some_and(|value| value == "1")
        }));
    }

    fn launcher_path(entries: &[&str]) -> std::ffi::OsString {
        std::env::join_paths(entries.iter().map(Path::new)).unwrap()
    }

    fn executable_tool_name(stem: &str) -> String {
        #[cfg(windows)]
        {
            format!("{stem}.exe")
        }
        #[cfg(not(windows))]
        {
            stem.to_string()
        }
    }

    /// The macOS GUI-launcher PATH, verbatim, must come first and must not
    /// be duplicated by the appended tool homes.
    #[test]
    fn pier_child_path_appends_tool_homes_after_the_launcher_entries() {
        let launcher = launcher_path(&["/usr/bin", "/bin", "/usr/sbin", "/sbin"]);
        let path = pier_child_path(Some(launcher.as_os_str()), Some(Path::new("/Users/op")));
        let entries: Vec<PathBuf> = std::env::split_paths(&path).collect();
        assert_eq!(
            entries.first(),
            Some(&PathBuf::from("/usr/bin")),
            "launcher PATH keeps priority: {entries:?}"
        );
        for home in [
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/Users/op/.local/bin",
        ] {
            assert!(
                entries
                    .iter()
                    .any(|entry| entry.as_path() == Path::new(home)),
                "{entries:?}"
            );
        }
        // A stripped launcher PATH plus the homes must not produce a second
        // copy of a standard dir.
        assert_eq!(
            entries
                .iter()
                .filter(|entry| entry.as_path() == Path::new("/usr/bin"))
                .count(),
            1,
            "{entries:?}"
        );
    }

    #[test]
    fn pier_child_path_keeps_the_operators_own_dirs_first() {
        let launcher = launcher_path(&["/custom/tools", "/usr/bin"]);
        let path = pier_child_path(Some(launcher.as_os_str()), None);
        let entries: Vec<PathBuf> = std::env::split_paths(&path).collect();
        assert_eq!(
            entries.first(),
            Some(&PathBuf::from("/custom/tools")),
            "{entries:?}"
        );
        // No configured home means no ~/.local/bin entry.
        assert!(
            !entries
                .iter()
                .any(|entry| entry.to_string_lossy().contains(".local")),
            "{entries:?}"
        );
    }

    fn write_executable(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn write_non_executable(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"not executable").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
    }

    #[test]
    fn resolve_tool_finds_a_tool_in_the_home_install_home() {
        let dir = tempfile::tempdir().unwrap();
        let file_name = executable_tool_name("oxmark-fixture-tool");
        let tool = dir.path().join(".local/bin").join(&file_name);
        write_executable(&tool);
        let launcher = launcher_path(&["/usr/bin", "/bin"]);
        // A synthetic name: a real name (`uv`) would race the host's own
        // installs in the well-known homes. Bare-name lookup finds `uv.exe`
        // on Windows as well as an extensionless binary on Unix.
        for query in ["oxmark-fixture-tool", file_name.as_str()] {
            let resolved =
                resolve_tool_in(Some(launcher.as_os_str()), Some(dir.path()), query).unwrap();
            assert_eq!(resolved, tool);
        }
    }

    #[test]
    fn resolve_tool_prefers_the_path_over_the_homes() {
        let on_path = tempfile::tempdir().unwrap();
        let in_home = tempfile::tempdir().unwrap();
        let file_name = executable_tool_name("oxmark-prefer-fixture-tool");
        write_executable(&on_path.path().join(&file_name));
        write_executable(&in_home.path().join(".local/bin").join(&file_name));
        let launcher = on_path.path().as_os_str();
        for query in ["oxmark-prefer-fixture-tool", file_name.as_str()] {
            let resolved = resolve_tool_in(Some(launcher), Some(in_home.path()), query).unwrap();
            assert_eq!(resolved, on_path.path().join(&file_name));
        }
    }

    #[test]
    fn resolve_tool_ignores_non_executable_candidates() {
        let dir = tempfile::tempdir().unwrap();
        let bin_dir = dir.path().join(".local/bin");
        let tool = bin_dir.join("oxmark-fixture-tool");
        write_non_executable(&tool);
        let text_tool = bin_dir.join("oxmark-fixture-tool.txt");
        write_non_executable(&text_tool);
        assert!(!is_executable_file(&tool));
        assert!(!is_executable_file(&text_tool));

        let launcher = launcher_path(&["/usr/bin", "/bin"]);
        let error = resolve_tool_in(
            Some(launcher.as_os_str()),
            Some(dir.path()),
            "oxmark-fixture-tool",
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("cannot find `oxmark-fixture-tool`"),
            "{error}"
        );
        assert!(
            error
                .replace('\\', "/")
                .contains(".local/bin/oxmark-fixture-tool"),
            "the probe list names every candidate: {error}"
        );
        assert!(resolve_tool_in(
            Some(launcher.as_os_str()),
            Some(dir.path()),
            "oxmark-fixture-tool.txt",
        )
        .is_err());
    }

    #[test]
    fn harness_child_env_synthesizes_path_for_a_stripped_launcher() {
        let mut command = tokio::process::Command::new("pier");
        let launcher = launcher_path(&["/usr/bin", "/bin"]);
        apply_harness_child_env_with(
            &mut command,
            Some(launcher.as_os_str()),
            Some(Path::new("/Users/op")),
        );
        let std_command = command.as_std();
        let path = std_command
            .get_envs()
            .find(|(key, _)| *key == "PATH")
            .and_then(|(_, value)| value)
            .unwrap();
        let entries: Vec<PathBuf> = std::env::split_paths(path).collect();
        assert_eq!(
            entries.first(),
            Some(&PathBuf::from("/usr/bin")),
            "{entries:?}"
        );
        assert_eq!(entries.get(1), Some(&PathBuf::from("/bin")), "{entries:?}");
        let local_bin = Path::new("/Users/op").join(".local").join("bin");
        assert!(entries.contains(&local_bin), "{entries:?}");
    }

    fn target_with_pin(pin: Option<&str>) -> PierTargetConfig {
        let mut args = vec![
            "--agent-import-path".to_string(),
            "oxagent_pier:OxAgentAgent".to_string(),
            "-m".to_string(),
            "xiaomi/mimo-v2.6-pro".to_string(),
            "--ak".to_string(),
            "binary_path=/dist/oxagent-linux-x86_64".to_string(),
        ];
        if let Some(pin) = pin {
            args.push("--ak".to_string());
            args.push(format!("reasoning_effort={pin}"));
        }
        args.push("--ak".to_string());
        args.push("temperature=1.0".to_string());
        PierTargetConfig {
            model: "xiaomi/mimo-v2.6-pro".to_string(),
            args,
            env: Default::default(),
        }
    }

    #[test]
    fn reasoning_override_replaces_the_configured_pin() {
        let target = target_with_pin(Some("medium"));
        let overridden = PierInvoker::target_with_reasoning(&target, Some("high")).unwrap();
        let reasoning: Vec<&String> = overridden
            .args
            .iter()
            .filter(|arg| arg.starts_with("reasoning_effort="))
            .collect();
        assert_eq!(
            reasoning,
            ["reasoning_effort=high"],
            "{:?}",
            overridden.args
        );
        // Exactly one pin, appended last, ahead of nothing — and the
        // unrelated kwargs survive untouched.
        assert_eq!(
            overridden.args.last().map(String::as_str),
            Some("reasoning_effort=high")
        );
        assert!(overridden
            .args
            .contains(&"binary_path=/dist/oxagent-linux-x86_64".to_string()));
        assert!(overridden.args.contains(&"temperature=1.0".to_string()));
    }

    #[test]
    fn reasoning_override_absent_keeps_the_target_verbatim() {
        let pinned = target_with_pin(Some("medium"));
        let untouched = PierInvoker::target_with_reasoning(&pinned, None).unwrap();
        assert_eq!(untouched.args, pinned.args);
        let bare = target_with_pin(None);
        assert_eq!(
            PierInvoker::target_with_reasoning(&bare, None)
                .unwrap()
                .args,
            bare.args
        );
    }

    #[test]
    fn reasoning_override_rejects_unknown_efforts() {
        let target = target_with_pin(None);
        let error = PierInvoker::target_with_reasoning(&target, Some("ultra"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("not one of"), "{error}");
        assert!(error.contains("ultra"), "{error}");
    }
}
