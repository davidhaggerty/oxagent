//! Gateway lifecycle management for the CLI — pid file, start/stop/status.
//!
//! The CLI uses a pid file at `<config_dir>/gateway.pid` to track a managed
//! gateway process it started, so other CLI invocations can stop or query it.
//! This is the only mechanism for CLI-gateway lifecycle coordination; no
//! external daemon manager or systemd unit is required.

use std::path::{Path, PathBuf};
use std::time::Duration;

// ---------------------------------------------------------------------------
// Pid file
// ---------------------------------------------------------------------------

pub(crate) fn pid_file_path(config_dir: &Path) -> PathBuf {
    config_dir.join("gateway.pid")
}

/// Read the PID from the pid file, if it exists and is parseable.
pub(crate) fn read_pid_file(config_dir: &Path) -> Option<u32> {
    let path = pid_file_path(config_dir);
    let content = std::fs::read_to_string(path).ok()?;
    content.trim().parse::<u32>().ok()
}

/// Remove the pid file. Best-effort — ignores missing-file errors.
pub(crate) fn remove_pid_file(config_dir: &Path) {
    let path = pid_file_path(config_dir);
    let _ = std::fs::remove_file(path);
}

/// Check whether a PID belongs to a running process on the local machine.
///
/// Uses `kill(pid, 0)` on Unix (probes existence without sending a signal),
/// `tasklist` on Windows (there is no `kill -0` equivalent), and returns
/// `false` on other platforms.
pub(crate) fn is_pid_running(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // kill -0 prints "No such process" to stderr for a dead/stale pid —
        // suppress it; the probe's outcome is what matters.
        std::process::Command::new("kill")
            .arg("-0")
            .arg(pid.to_string())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    #[cfg(windows)]
    {
        windows_tasklist_record(pid).is_some_and(|record| !record.is_empty())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        false
    }
}

/// The `tasklist` CSV record for `pid` — `Some(empty)` when no process
/// carries the PID, `None` when the probe itself fails. Existence and image
/// name both come from this one record (`"oxagent.exe","1234","Console",…`).
///
/// A no-match query still exits 0 and prints its `INFO: No tasks are running…`
/// banner on stdout, so only a quoted CSV record counts as a process.
#[cfg(windows)]
fn windows_tasklist_record(pid: u32) -> Option<String> {
    let output = std::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    Some(
        stdout
            .lines()
            .map(str::trim)
            .find(|line| line.starts_with('"'))
            .unwrap_or_default()
            .to_string(),
    )
}

/// Whether a running PID belongs to an oxagent gateway binary.
///
/// A pid file can go stale, and a dead gateway's PID can be recycled by an
/// unrelated process. `gateway stop` must never signal a process that is not
/// ours, so identity is verified before any signal is sent: `ps -p <pid> -o
/// comm=` on Unix and `tasklist /FO CSV` on Windows yield the executable
/// image without arguments (basename on Linux, full path on macOS, image
/// name on Windows) — all forms end in `oxagent` / `oxagent.exe`.
#[cfg(unix)]
pub(crate) fn pid_is_oxagent(pid: u32) -> bool {
    if !is_pid_running(pid) {
        return false;
    }
    std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "comm="])
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|comm| comm.trim().ends_with("oxagent"))
        .unwrap_or(false)
}

#[cfg(windows)]
pub(crate) fn pid_is_oxagent(pid: u32) -> bool {
    let Some(record) = windows_tasklist_record(pid) else {
        return false;
    };
    // First CSV field is the quoted image name: `"oxagent.exe"`. Windows
    // recycles PIDs just like Unix, so the image name is the identity check.
    record
        .split(',')
        .next()
        .map(|image| {
            image
                .trim_matches('"')
                .to_ascii_lowercase()
                .ends_with("oxagent.exe")
        })
        .unwrap_or(false)
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn pid_is_oxagent(_pid: u32) -> bool {
    // No portable process-identity probe on other platforms — keep the
    // historical pid-file-trusting behavior there.
    true
}

/// Probe `/health` on the gateway to verify it is responding.
pub(crate) async fn gateway_healthy(bind: &str, port: u16) -> bool {
    let host = crate::gateway_client::loopback_host(bind);
    let url = format!("http://{host}:{port}/health");
    let Ok(client) = reqwest::Client::builder().no_proxy().build() else {
        return false;
    };
    let Ok(response) = client
        .get(&url)
        .timeout(Duration::from_secs(2))
        .send()
        .await
    else {
        return false;
    };
    // The gateway's /health returns {"status":"ok","timestamp":...}. Any
    // other responder — a 404/500 from a foreign server, an HTML page, a
    // proxy error body — is NOT our gateway even when the HTTP request
    // itself succeeds. Without this, `gateway status` labeled a random
    // file server on the port as "Gateway is responding … Health: ✓"
    // (verified live, cycle #373).
    response.status().is_success() && {
        let Ok(body) = response.text().await else {
            return false;
        };
        is_gateway_health_body(&body)
    }
}

/// Whether a `/health` response body is the gateway's own (a JSON object with
/// `"status": "ok"`). Pure — unit-testable without a network.
fn is_gateway_health_body(body: &str) -> bool {
    let Ok(json) = serde_json::from_str::<serde_json::Value>(body) else {
        return false;
    };
    json.get("status").and_then(|status| status.as_str()) == Some("ok")
}

/// Derive the config directory (parent of the config file path).
pub(crate) fn config_dir_from_path(config_path: &Path) -> PathBuf {
    config_path.parent().unwrap_or(config_path).to_path_buf()
}

// ---------------------------------------------------------------------------
// Status
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(crate) struct GatewayStatus {
    /// Whether a managed gateway process appears to be running.
    pub running: bool,
    /// PID from the pid file (may be stale).
    pub pid: Option<u32>,
    /// Whether the gateway's `/health` endpoint responded.
    pub healthy: bool,
    /// The port the gateway is configured to listen on.
    pub port: u16,
    /// The bind address.
    pub bind: String,
    /// Path to the config file.
    pub config_path: PathBuf,
    /// Path to the memory database.
    pub memory_db_path: PathBuf,
}

/// Read the gateway status from the pid file and a health probe.
pub(crate) async fn gateway_status(config: &config::Config, config_path: &Path) -> GatewayStatus {
    let config_dir = config_dir_from_path(config_path);
    let pid = read_pid_file(&config_dir);
    // The pid file PID only counts as the managed gateway when it actually is
    // one — a stale file may point at a dead PID or a recycled foreign one.
    let pid_running = pid.is_some_and(pid_is_oxagent);
    let healthy = gateway_healthy(&config.gateway.bind, config.gateway.port).await;

    GatewayStatus {
        running: pid_running && healthy,
        pid,
        healthy,
        port: config.gateway.port,
        bind: config.gateway.bind.clone(),
        config_path: config_path.to_path_buf(),
        memory_db_path: config.resolved_memory_path(),
    }
}

// ---------------------------------------------------------------------------
// Stop
// ---------------------------------------------------------------------------

/// Stop the managed gateway. Sends SIGTERM on Unix; on Windows terminates via
/// `taskkill /F` — a detached console process has no cross-process graceful
/// signal (the gateway's Ctrl+C handler only fires on its own console).
/// Removes the pid file. Reports success but is a no-op if no managed gateway
/// is tracked.
pub(crate) fn stop_managed_gateway(config_dir: &Path) -> std::io::Result<bool> {
    let Some(pid) = read_pid_file(config_dir) else {
        return Ok(false);
    };

    if !is_pid_running(pid) {
        // Dead PID — the pid file is stale. Clear it (the documented path
        // `gateway status` points at); nothing was signaled, so report that
        // no managed gateway was running (the caller prints "No managed
        // gateway was running." — consistent with status's "use stop to
        // clear it" guidance; "Gateway stopped." would be a lie).
        remove_pid_file(config_dir);
        return Ok(false);
    }

    if !pid_is_oxagent(pid) {
        // Alive, but not an oxagent process — the pid file PID was recycled by
        // an unrelated process. Never signal it; clear the stale file and
        // report that no managed gateway was running.
        remove_pid_file(config_dir);
        return Ok(false);
    }

    // SIGTERM (15) on Unix; on Windows the identity-verified process is
    // terminated with `taskkill /F` (see the fn doc — no graceful
    // cross-process console signal exists there).
    #[cfg(unix)]
    let stopped = std::process::Command::new("kill")
        .arg("-TERM")
        .arg(pid.to_string())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);

    #[cfg(not(unix))]
    let stopped = std::process::Command::new("taskkill")
        .arg("/PID")
        .arg(pid.to_string())
        .arg("/F")
        .status()
        .map(|s| s.success())
        .unwrap_or(false);

    remove_pid_file(config_dir);
    Ok(stopped)
}

// ---------------------------------------------------------------------------
// Start (background)
// ---------------------------------------------------------------------------

/// Spawn a managed gateway process in the background and print a banner.
///
/// The child process runs `oxagent gateway start` (foreground — no flag) with
/// the given config path. This function:
/// 1. Spawns the child (detached — no stdin, no inherited handles)
/// 2. Writes the child's PID to the pid file
/// 3. Polls `/health` until the gateway is ready (up to 15 seconds)
/// 4. Returns the child handle
///
/// On failure at any step, the child is killed and the pid file removed.
pub(crate) async fn start_managed_gateway(
    config: &config::Config,
    config_path: &Path,
) -> anyhow::Result<std::process::Child> {
    let config_dir = config_dir_from_path(config_path);

    // Spawn the gateway binary as a detached child.
    let self_exe = std::env::current_exe()
        .map_err(|e| anyhow::anyhow!("Cannot determine binary path: {e}"))?;

    let mut cmd = std::process::Command::new(&self_exe);
    // `gateway start` with no flag already runs in the foreground — the
    // `--background` bool opts INTO the managed-spawn path. Don't pass an
    // explicit `--foreground`: it was never declared on `GatewayAction::Start`,
    // so clap rejected it and the health poll below could never succeed.
    cmd.arg("gateway").arg("start");
    cmd.arg("--config").arg(config_path);
    // Detach: no stdin/stdout inheritance. Stderr goes to a per-spawn temp
    // file so an early exit (e.g. the port is already in use) can surface the
    // child's own error instead of a blind poll timing out — or worse,
    // answering another gateway on the same port and reporting success while
    // this child is dead. The file is removed once the outcome is known.
    cmd.stdin(std::process::Stdio::null());
    cmd.stdout(std::process::Stdio::null());
    let stderr_path = std::env::temp_dir().join(format!(
        "oxagent-gateway-{}-{}.stderr.log",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default(),
    ));
    let stderr_handle = std::fs::File::create(&stderr_path)
        .map_err(|e| anyhow::anyhow!("Failed to create gateway stderr log: {e}"))?;
    cmd.stderr(std::process::Stdio::from(stderr_handle));

    let mut child = cmd
        .spawn()
        .map_err(|e| anyhow::anyhow!("Failed to spawn gateway process: {e}"))?;
    let child_pid = child.id();

    // Write pid file with the child's PID. The gateway itself also writes this
    // file at startup (server.rs::serve), so both launchers and the gateway
    // converge on the same PID file as the single source of truth. The CLI's
    // write happens first (before the gateway finishes initializing) so an
    // immediate `gateway stop` after `gateway start --background` finds the PID
    // without racing the gateway's own write.
    let pid_path = pid_file_path(&config_dir);
    if let Some(parent) = pid_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&pid_path, format!("{child_pid}"))?;

    // Poll health endpoint until the gateway is ready. Show a spinner on stderr
    // so the user sees progress during the (up to 15s) wait instead of
    // appearing hung.
    use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};
    use std::io::IsTerminal;
    let host = crate::gateway_client::loopback_host(&config.gateway.bind);
    let health_url = format!("http://{host}:{}/health", config.gateway.port);
    let client = reqwest::Client::builder()
        .no_proxy()
        .build()
        .map_err(|e| anyhow::anyhow!("Failed to build HTTP client: {e}"))?;

    let spinner = ProgressBar::new(0);
    spinner.set_style(
        ProgressStyle::with_template("{spinner} {msg}")
            .expect("static template string is valid")
            .tick_chars("⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏"),
    );
    spinner.set_draw_target(if std::io::stderr().is_terminal() {
        ProgressDrawTarget::stderr()
    } else {
        ProgressDrawTarget::hidden()
    });
    spinner.enable_steady_tick(Duration::from_millis(120));
    spinner.set_message("Waiting for gateway to become ready…");

    let mut attempts = 0u16;
    let max_attempts = 60u16; // 60 × 250ms = 15 seconds
    loop {
        tokio::time::sleep(Duration::from_millis(250)).await;

        // The child died before becoming ready (e.g. the port is already in
        // use) — surface its own error instead of polling an unrelated
        // responder on the same port and declaring success for a dead child.
        if let Some(status) = child.try_wait().ok().flatten() {
            let _ = child.kill(); // already exited; harmless
            remove_pid_file(&config_dir);
            let detail = gateway_stderr_tail(&stderr_path);
            let _ = std::fs::remove_file(&stderr_path);
            anyhow::bail!("Gateway exited before becoming ready ({status}){}", detail);
        }

        if client
            .get(&health_url)
            .timeout(Duration::from_secs(1))
            .send()
            .await
            .is_ok()
        {
            break;
        }
        attempts += 1;
        if attempts >= max_attempts {
            spinner.abandon_with_message("Gateway did not become ready.");
            let _ = child.kill();
            remove_pid_file(&config_dir);
            let detail = gateway_stderr_tail(&stderr_path);
            let _ = std::fs::remove_file(&stderr_path);
            anyhow::bail!(
                "Gateway did not become ready within {} seconds{}",
                (max_attempts * 250) / 1000,
                detail
            );
        }
    }
    // Ready — the child's stderr file is no longer needed.
    let _ = std::fs::remove_file(&stderr_path);
    spinner.finish_with_message("Gateway ready.");

    Ok(child)
}

/// Tail of the child's stderr log, formatted for an error message. Returns an
/// empty string when the log is missing/empty; otherwise `": "` + the last
/// non-empty line (the child's error is the final thing it prints on exit).
fn gateway_stderr_tail(stderr_path: &Path) -> String {
    let Ok(content) = std::fs::read_to_string(stderr_path) else {
        return String::new();
    };
    content
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(|line| format!(": {line}"))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
