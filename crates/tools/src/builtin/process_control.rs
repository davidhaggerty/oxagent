//! `process_control` — status / wait / kill over the session's background
//! process jobs (`process_exec { background: true }`), plus `until`
//! predicates that wait on world state instead of a job's lifetime.

use super::sandbox_read_path_in;
use crate::tool_context::ToolContext;
use crate::{invalid_params, ProcessJobRegistry, Tool, ToolResult, ToolSchema};
use async_trait::async_trait;
use shared::error::{Error, Result};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Hard cap on `wait`'s blocking window: it is a poll, not a foreground
/// execution — a model that needs longer re-calls `wait`.
const WAIT_CAP_SECONDS: u64 = 120;

/// Blocking window `wait` takes when the call omits `timeout_seconds`. A
/// service that is already up answers the first probe, so the default must
/// leave room to re-call instead of spending the whole cap on arrival.
const WAIT_DEFAULT_SECONDS: u64 = 30;

/// `until` poll cadence: one probe of every check, then a short pause. A
/// condition that already holds returns before the pause, so readiness costs
/// one probe rather than one sleep.
const UNTIL_POLL: Duration = Duration::from_millis(100);

/// Per-attempt budget for one `port` or `http` probe. A refused connection
/// answers immediately; an unroutable host is the case this bounds.
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// How much of a file a `contains` predicate scans. Readiness markers and log
/// tails are line-sized; a large artifact must not be slurped per poll.
const FILE_PROBE_MAX_BYTES: u64 = 256 * 1024;

#[derive(Debug, Default)]
pub struct ProcessControlTool;

/// `wait`'s parameters, as the schema advertises them.
#[derive(serde::Deserialize)]
struct ControlParams {
    #[serde(default)]
    job_id: Option<String>,
    action: String,
    timeout_seconds: Option<u64>,
    #[serde(default)]
    until: Vec<UntilCheck>,
}

/// What a `wait` call is being asked to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ControlAction {
    Status,
    Wait,
    Kill,
}

impl ControlAction {
    fn parse(raw: &str) -> Result<Self> {
        match raw {
            "status" => Ok(Self::Status),
            "wait" => Ok(Self::Wait),
            "kill" => Ok(Self::Kill),
            other => Err(Error::Tool(format!(
                "Unknown process_control action `{other}` — use \"status\", \"wait\", or \"kill\"."
            ))),
        }
    }
}

/// Which world-state condition one `until` entry reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum UntilKind {
    /// The job reached a terminal state (the plain `wait` condition).
    Job,
    /// A TCP listener accepts a connection.
    Port,
    /// An HTTP endpoint answers with the expected status and body.
    Http,
    /// A file exists, optionally carrying a substring.
    File,
}

impl UntilKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Job => "job",
            Self::Port => "port",
            Self::Http => "http",
            Self::File => "file",
        }
    }
}

/// One condition. `kind` selects which fields apply; every other field is
/// rejected so a mistyped predicate fails loudly instead of polling out its
/// whole timeout.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct UntilCheck {
    kind: UntilKind,
    #[serde(default)]
    job_id: Option<String>,
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    status: Option<u16>,
    #[serde(default)]
    body_contains: Option<String>,
    #[serde(default)]
    path: Option<PathBuf>,
    #[serde(default)]
    contains: Option<String>,
}

impl UntilCheck {
    fn job(job_id: &str) -> Self {
        Self {
            kind: UntilKind::Job,
            job_id: Some(job_id.to_string()),
            host: None,
            port: None,
            url: None,
            status: None,
            body_contains: None,
            path: None,
            contains: None,
        }
    }

    /// The wire label for one check, so a result names which condition held or
    /// which one is still outstanding.
    fn label(&self) -> String {
        match self.kind {
            UntilKind::Job => format!("job {}", self.job_id.as_deref().unwrap_or_default()),
            UntilKind::Port => format!(
                "port {}:{}",
                self.host.as_deref().unwrap_or("127.0.0.1"),
                self.port.unwrap_or_default()
            ),
            UntilKind::Http => {
                let url = self.url.as_deref().unwrap_or_default();
                match (self.status, self.body_contains.as_deref()) {
                    (None, None) => format!("http {url}"),
                    (Some(status), None) => format!("http {url} → {status}"),
                    (None, Some(needle)) => format!("http {url} carrying `{needle}`"),
                    (Some(status), Some(needle)) => {
                        format!("http {url} → {status} carrying `{needle}`")
                    }
                }
            }
            UntilKind::File => match self.contains.as_deref() {
                None => format!("file {}", display_path(self.path.as_deref())),
                Some(needle) => format!(
                    "file {} containing `{needle}`",
                    display_path(self.path.as_deref())
                ),
            },
        }
    }

    /// Reject a predicate the evaluator cannot read, naming the field the
    /// caller meant to set.
    fn validate(&self, position: usize) -> Result<()> {
        let n = position + 1;
        let stray = |field: &str, present: bool| -> Result<()> {
            if present {
                return Err(Error::Tool(format!(
                    "process_control `until` check #{n} is kind `{}`, which takes no `{field}` — \
                     one check reads one condition; drop the field or give it its own check.",
                    self.kind.as_str()
                )));
            }
            Ok(())
        };
        match self.kind {
            UntilKind::Job => {
                if self.job_id.as_deref().filter(|id| !id.is_empty()).is_none() {
                    return Err(Error::Tool(format!(
                        "process_control `until` check #{n} is kind `job` and needs `job_id` — \
                         pass the `bj_…` id the launch result named."
                    )));
                }
                stray("host", self.host.is_some())?;
                stray("port", self.port.is_some())?;
                stray("url", self.url.is_some())?;
                stray("status", self.status.is_some())?;
                stray("body_contains", self.body_contains.is_some())?;
                stray("path", self.path.is_some())?;
                stray("contains", self.contains.is_some())?;
            }
            UntilKind::Port => {
                if self.port.is_none() {
                    return Err(Error::Tool(format!(
                        "process_control `until` check #{n} is kind `port` and needs `port` — \
                         e.g. {{\"kind\":\"port\",\"port\":8000}}; `host` defaults to 127.0.0.1."
                    )));
                }
                stray("job_id", self.job_id.is_some())?;
                stray("url", self.url.is_some())?;
                stray("status", self.status.is_some())?;
                stray("body_contains", self.body_contains.is_some())?;
                stray("path", self.path.is_some())?;
                stray("contains", self.contains.is_some())?;
            }
            UntilKind::Http => {
                let url = self.url.as_deref().unwrap_or_default();
                if url.is_empty() {
                    return Err(Error::Tool(format!(
                        "process_control `until` check #{n} is kind `http` and needs `url` — \
                         e.g. {{\"kind\":\"http\",\"url\":\"http://127.0.0.1:8000/health\"}}."
                    )));
                }
                let parsed = url::Url::parse(url).map_err(|err| {
                    Error::Tool(format!(
                        "process_control `until` check #{n} has an unparseable `url` ({err}) — \
                         pass an absolute URL such as http://127.0.0.1:8000/health."
                    ))
                })?;
                if !matches!(parsed.scheme(), "http" | "https") {
                    return Err(Error::Tool(format!(
                        "process_control `until` check #{n} has scheme `{}` — the http check \
                         speaks http and https only.",
                        parsed.scheme()
                    )));
                }
                if let Some(status) = self.status {
                    if !(100..=599).contains(&status) {
                        return Err(Error::Tool(format!(
                            "process_control `until` check #{n} has `status` {status}, which is \
                             not an HTTP status code (100–599)."
                        )));
                    }
                }
                stray("job_id", self.job_id.is_some())?;
                stray("host", self.host.is_some())?;
                stray("port", self.port.is_some())?;
                stray("path", self.path.is_some())?;
                stray("contains", self.contains.is_some())?;
            }
            UntilKind::File => {
                if self
                    .path
                    .as_deref()
                    .filter(|path| !path.as_os_str().is_empty())
                    .is_none()
                {
                    return Err(Error::Tool(format!(
                        "process_control `until` check #{n} is kind `file` and needs `path` — \
                         workspace-relative or absolute, e.g. {{\"kind\":\"file\",\"path\":\"target/ready\"}}."
                    )));
                }
                stray("job_id", self.job_id.is_some())?;
                stray("host", self.host.is_some())?;
                stray("port", self.port.is_some())?;
                stray("url", self.url.is_some())?;
                stray("status", self.status.is_some())?;
                stray("body_contains", self.body_contains.is_some())?;
            }
        }
        Ok(())
    }
}

fn display_path(path: Option<&Path>) -> String {
    path.map(|path| path.display().to_string())
        .unwrap_or_default()
}

/// One check's verdict on one probe.
struct CheckOutcome {
    label: String,
    satisfied: bool,
    detail: String,
}

impl CheckOutcome {
    fn render(&self) -> String {
        format!("{}: {}", self.label, self.detail)
    }
}

/// The verdict of one `until` wait.
struct UntilReport {
    satisfied: bool,
    elapsed_ms: u64,
    timeout_seconds: u64,
    outcomes: Vec<CheckOutcome>,
}

impl UntilReport {
    fn render(&self) -> String {
        let conditions = self
            .outcomes
            .iter()
            .map(CheckOutcome::render)
            .collect::<Vec<_>>()
            .join("; ");
        if self.satisfied {
            return format!(
                "All {} condition(s) hold after {} ms — {conditions}.",
                self.outcomes.len(),
                self.elapsed_ms
            );
        }
        format!(
            "Not all conditions hold after {} ms (timeout_seconds {}) — {conditions}. Re-call \
             `wait` with a larger timeout_seconds (cap {WAIT_CAP_SECONDS}) if the condition \
             legitimately needs longer; a probe that can never succeed names the reason here \
             instead of sleeping out the window.",
            self.elapsed_ms, self.timeout_seconds
        )
    }
}

#[async_trait]
impl Tool for ProcessControlTool {
    fn name(&self) -> &str {
        "process_control"
    }

    fn concurrency(&self) -> crate::ToolConcurrency {
        crate::ToolConcurrency::Parallel
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            "process_control",
            include_str!("../../../../prompts/process-control-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "job_id": { "type": "string", "description": "bj_… id; required for status/kill." },
                    "action": { "type": "string", "enum": ["status", "wait", "kill"] },
                    "timeout_seconds": { "type": "integer", "description": "wait only: ceiling in seconds (default 30, cap 120)." },
                    "until": {
                        "type": "array",
                        "description": "wait only: conditions that must all hold, probed before any pause. Kind: job (job_id) | port (port, host) | http (url, status, body_contains) | file (path, contains).",
                        "items": {
                            "type": "object",
                            "required": ["kind"],
                            "additionalProperties": false,
                            "properties": {
                                "kind": { "enum": ["job", "port", "http", "file"] },
                                "job_id": { "type": "string" },
                                "host": { "type": "string" },
                                "port": { "type": "integer" },
                                "url": { "type": "string" },
                                "status": { "type": "integer" },
                                "body_contains": { "type": "string" },
                                "path": { "type": "string" },
                                "contains": { "type": "string" }
                            }
                        }
                    }
                },
                "required": ["action"],
                "additionalProperties": false
            }),
        )
        .with_short_description("Check on, wait for, or stop a background job.")
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let params: ControlParams =
            serde_json::from_value(params).map_err(|e| invalid_params("process_control", &e))?;

        let action = ControlAction::parse(&params.action)?;

        if !params.until.is_empty() {
            if action != ControlAction::Wait {
                return Err(Error::Tool(format!(
                    "`until` belongs to action \"wait\"; action \"{}\" takes only `job_id` — call \
                     {{\"action\":\"wait\",\"until\":[…]}} to wait on a condition.",
                    params.action
                )));
            }
            return self.wait_for_conditions(&ctx, params).await;
        }

        let job_id = require_job_id(&params)?;
        let registry = require_registry(&ctx)?;
        let status = match action {
            ControlAction::Status => registry.status(&job_id),
            ControlAction::Wait => registry.wait(&job_id, wait_timeout(&params)).await,
            ControlAction::Kill => Some(registry.kill(&job_id).await?),
        };

        let Some(status) = status else {
            return Err(registry.unknown_job_error(&job_id));
        };
        let line = status.render_line();
        let exit_code = match &status.state {
            crate::ProcessJobState::Exited { code } => *code,
            _ => None,
        };
        let state_label = status.state.label();
        let mut output = format!("{line}\nOutput: {} (read it any time)", status.spool_path);
        if action == ControlAction::Wait && !status.state.is_terminal() {
            output.push('\n');
            output.push_str(&still_running_note(wait_timeout_seconds(&params)));
        }
        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output,
            error: None,
            data: Some(serde_json::json!({
                "job_id": status.id,
                "state": state_label,
                "exit_code": exit_code,
                "spool_path": status.spool_path,
            })),
        })
    }
}

impl ProcessControlTool {
    /// `wait` with `until` checks: probe each condition, return the moment all
    /// hold, and stop at the deadline with the per-check verdict either way.
    async fn wait_for_conditions(
        &self,
        ctx: &ToolContext,
        params: ControlParams,
    ) -> Result<ToolResult> {
        let mut checks = Vec::with_capacity(params.until.len() + 1);
        if let Some(job_id) = params.job_id.as_deref().filter(|id| !id.is_empty()) {
            checks.push(UntilCheck::job(job_id));
        }
        checks.extend(params.until.iter().cloned());
        for (position, check) in checks.iter().enumerate() {
            check.validate(position)?;
        }

        let timeout_seconds = wait_timeout_seconds(&params);
        let report = await_until(ctx, &checks, Duration::from_secs(timeout_seconds)).await?;
        let output = report.render();
        let checks: Vec<serde_json::Value> = report
            .outcomes
            .iter()
            .map(|outcome| {
                serde_json::json!({
                    "check": outcome.label,
                    "satisfied": outcome.satisfied,
                    "detail": outcome.detail,
                })
            })
            .collect();
        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output,
            error: None,
            data: Some(serde_json::json!({
                "action": "wait",
                "satisfied": report.satisfied,
                "elapsed_ms": report.elapsed_ms,
                "timeout_seconds": report.timeout_seconds,
                "checks": checks,
            })),
        })
    }
}

fn require_registry(ctx: &ToolContext) -> Result<&ProcessJobRegistry> {
    ctx.process_jobs.as_deref().ok_or_else(|| {
        Error::Tool(
            "Background jobs are not available in this session (no job registry is wired)."
                .to_string(),
        )
    })
}

fn require_job_id(params: &ControlParams) -> Result<String> {
    params
        .job_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            Error::Tool(format!(
                "process_control action \"{}\" needs `job_id` — pass the `bj_…` id the launch \
                 result named, or call {{\"action\":\"wait\",\"until\":[…]}} to wait on world \
                 state that no job id owns.",
                params.action
            ))
        })
}

fn wait_timeout_seconds(params: &ControlParams) -> u64 {
    params
        .timeout_seconds
        .unwrap_or(WAIT_DEFAULT_SECONDS)
        .clamp(1, WAIT_CAP_SECONDS)
}

fn wait_timeout(params: &ControlParams) -> Duration {
    Duration::from_secs(wait_timeout_seconds(params))
}

/// The note a `wait` returns when it spent its whole window on a job that is
/// still running. The loop it heads off: re-issuing the same `wait` costs
/// another turn and learns nothing, while the completion notice would have
/// delivered the exit for free at the next boundary.
fn still_running_note(ceiling_seconds: u64) -> String {
    format!(
        "Still running when the {ceiling_seconds}s wait window expired — the job did not exit, so \
         re-issuing `wait` spends another turn for the same answer. Do the reads you need now (the \
         spool path above is current) or end the turn: the completion notice delivers the exit at \
         the next boundary."
    )
}

/// Probe every check, pause, repeat — with the first probe taken before any
/// pause, so an already-true condition costs one probe and no waiting.
async fn await_until(
    ctx: &ToolContext,
    checks: &[UntilCheck],
    timeout: Duration,
) -> Result<UntilReport> {
    let client = if checks.iter().any(|check| check.kind == UntilKind::Http) {
        Some(probe_client()?)
    } else {
        None
    };
    let registry = ctx.process_jobs.as_deref();
    let started = std::time::Instant::now();
    loop {
        let mut outcomes = Vec::with_capacity(checks.len());
        for check in checks {
            outcomes.push(probe_check(ctx, registry, client.as_ref(), check).await?);
        }
        let satisfied = outcomes.iter().all(|outcome| outcome.satisfied);
        let elapsed = started.elapsed();
        if satisfied || elapsed >= timeout {
            return Ok(UntilReport {
                satisfied,
                elapsed_ms: u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
                timeout_seconds: timeout.as_secs(),
                outcomes,
            });
        }
        tokio::time::sleep(UNTIL_POLL).await;
    }
}

fn probe_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(PROBE_TIMEOUT)
        // A readiness probe reads one local endpoint; an inherited proxy would
        // answer for the wrong server.
        .no_proxy()
        .build()
        .map_err(|err| Error::Tool(format!("Could not build the HTTP probe client: {err}")))
}

async fn probe_check(
    ctx: &ToolContext,
    registry: Option<&ProcessJobRegistry>,
    client: Option<&reqwest::Client>,
    check: &UntilCheck,
) -> Result<CheckOutcome> {
    let label = check.label();
    let (satisfied, detail) = match check.kind {
        UntilKind::Job => {
            let job_id = check.job_id.as_deref().unwrap_or_default();
            let Some(registry) = registry else {
                return Err(Error::Tool(
                    "Background jobs are not available in this session (no job registry is \
                     wired), so a `job` check cannot be read — use a `port`, `http`, or `file` \
                     check instead."
                        .to_string(),
                ));
            };
            // A zero-length `wait` is one status read that delivers the
            // completion notice when the job is already terminal.
            match registry.wait(job_id, Duration::ZERO).await {
                Some(status) => (status.state.is_terminal(), status.state.label().to_string()),
                None => return Err(registry.unknown_job_error(job_id)),
            }
        }
        UntilKind::Port => {
            let host = check.host.as_deref().unwrap_or("127.0.0.1");
            require_local_or_network_grant(ctx, host, "port")?;
            probe_port(host, check.port.unwrap_or_default()).await
        }
        UntilKind::Http => {
            let url = check.url.as_deref().unwrap_or_default();
            let host = url::Url::parse(url)
                .ok()
                .and_then(|parsed| parsed.host_str().map(str::to_string))
                .unwrap_or_default();
            require_local_or_network_grant(ctx, &host, "http")?;
            let Some(client) = client else {
                return Err(Error::Tool(
                    "The HTTP probe client is unavailable for this call.".to_string(),
                ));
            };
            probe_http(client, url, check.status, check.body_contains.as_deref()).await
        }
        UntilKind::File => {
            let path = check.path.clone().unwrap_or_default();
            probe_file(ctx, &path, check.contains.as_deref())?
        }
    };
    Ok(CheckOutcome {
        label,
        satisfied,
        detail,
    })
}

/// A condition may reach off this machine only when the session's grant
/// already allows network egress; loopback readiness is local and ungated.
fn require_local_or_network_grant(ctx: &ToolContext, host: &str, kind: &str) -> Result<()> {
    if host_is_local(host) || super::session_grants_network(ctx) {
        return Ok(());
    }
    Err(Error::Tool(format!(
        "process_control `until` {kind} check for `{host}` would leave this machine, and this \
         run's sandbox grants no network. Probe the loopback address the service listens on \
         (127.0.0.1, ::1, localhost); off-host readiness needs a session whose sandbox mode \
         grants network."
    )))
}

fn host_is_local(host: &str) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    bare.eq_ignore_ascii_case("localhost")
        || bare
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

async fn probe_port(host: &str, port: u16) -> (bool, String) {
    let attempt = tokio::net::TcpStream::connect((host, port));
    match tokio::time::timeout(PROBE_TIMEOUT, attempt).await {
        Ok(Ok(_stream)) => (true, "accepting connections".to_string()),
        Ok(Err(err)) => (false, format!("no listener yet: {err}")),
        Err(_) => {
            // On loopback a bound listener completes SYN-ACK in the kernel
            // backlog; a timeout means nothing is accepting on the port.
            // Windows briefly drops SYNs to a just-closed ephemeral port
            // instead of RSTing them, which otherwise hides "no listener yet".
            if host_is_local(host) {
                (
                    false,
                    format!(
                        "no listener yet: no answer within {} s",
                        PROBE_TIMEOUT.as_secs()
                    ),
                )
            } else {
                (
                    false,
                    format!("no answer within {} s", PROBE_TIMEOUT.as_secs()),
                )
            }
        }
    }
}

async fn probe_http(
    client: &reqwest::Client,
    url: &str,
    want_status: Option<u16>,
    body_contains: Option<&str>,
) -> (bool, String) {
    let response = match client.get(url).send().await {
        Ok(response) => response,
        Err(err) => return (false, format!("no answer yet: {err}")),
    };
    let status = response.status().as_u16();
    match want_status {
        Some(want) if status != want => {
            return (false, format!("HTTP {status}, waiting for {want}"));
        }
        None if status >= 400 => return (false, format!("HTTP {status}")),
        _ => {}
    }
    let Some(needle) = body_contains else {
        return (true, format!("HTTP {status}"));
    };
    match response.text().await {
        Ok(body) if body.contains(needle) => (true, format!("HTTP {status} carrying `{needle}`")),
        Ok(_) => (false, format!("HTTP {status} without `{needle}`")),
        Err(err) => (false, format!("HTTP {status}, body unreadable: {err}")),
    }
}

fn probe_file(ctx: &ToolContext, path: &Path, contains: Option<&str>) -> Result<(bool, String)> {
    // `must_exist = false`: an absent marker is the ordinary not-yet case, not
    // a tool error. Masked-state and traversal denials still fail the call.
    let resolved = sandbox_read_path_in(ctx, path, false)?;
    if !resolved.exists() {
        return Ok((false, "not there yet".to_string()));
    }
    let Some(needle) = contains else {
        return Ok((true, "exists".to_string()));
    };
    if !resolved.is_file() {
        return Ok((false, "exists but is not a regular file".to_string()));
    }
    let text = read_prefix(&resolved).map_err(|err| {
        Error::Tool(format!(
            "process_control `until` file check could not read '{}': {err}",
            path.display()
        ))
    })?;
    if text.contains(needle) {
        Ok((true, format!("contains `{needle}`")))
    } else {
        Ok((
            false,
            format!("no `{needle}` yet (scanned {} bytes)", text.len()),
        ))
    }
}

fn read_prefix(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut reader = std::fs::File::open(path)?.take(FILE_PROBE_MAX_BYTES);
    let mut buffer = Vec::new();
    reader.read_to_end(&mut buffer)?;
    Ok(String::from_utf8_lossy(&buffer).into_owned())
}
