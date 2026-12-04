use std::{
    path::PathBuf,
    process::Stdio,
    sync::atomic::AtomicBool,
    sync::{Arc, Mutex},
};
use tauri::{Manager, State};

pub(crate) use client_mode::{client_connect, client_disconnect, client_status};
pub(crate) use events::{
    goal_subscribe, router_subscribe, stream_agent_activity, stream_oxloop_events, swarm_subscribe,
};
pub(crate) use haptics::haptic_tick;
pub(crate) use manager::{
    build_http_client, build_stream_http_client, gateway_auth_token, generate_session_token,
    load_or_mint_gateway_token, GatewayManager,
};
pub(crate) use proxy::gateway_request;
pub(crate) use remote::{
    remote_pairing_info, rotate_gateway_token, set_gateway_tls, set_pairing_address,
    set_remote_broadcast, verify_pairing_reachability,
};
pub(crate) use terminals::Terminals;
pub(crate) use terminals::{kill_terminal, resize_terminal, spawn_terminal, write_terminal};

// Test-only surface: the moved clusters' helpers the test module reaches
// through the crate root. Gated out of release builds entirely, so no
// unused-import suppression is needed.
#[cfg(test)]
pub(crate) use gateway_log::GatewayLogWriter;
#[cfg(test)]
pub(crate) use manager::{foreign_gateway_error, is_pid_running, kill_process, SpawnBreaker};
#[cfg(test)]
pub(crate) use proxy::request_timeout;
#[cfg(test)]
pub(crate) use remote::{
    broadcast_bind, broadcast_needs_token_write, gateway_binds_beyond_loopback, pairing_host,
    select_lan_ip, set_gateway_auth_token, set_gateway_bind,
};
mod capture;
mod client_mode;
mod clipboard;
mod diagnostics;
mod events;
mod fd;
mod gateway_log;
mod gateway_watch;
mod haptics;
mod manager;
mod proxy;
mod recycle;
mod remote;
mod terminals;
mod webview_memory;
pub(crate) use capture::capture_app_viewport;
pub(crate) use clipboard::write_clipboard;
pub(crate) use recycle::recycle_web_content_process;
pub(crate) use recycle::webcontent_footprint_bytes;

// MARK: Remote pairing (Pair with Phone…)

#[cfg(test)]
mod tests;

fn loopback_host(base_url: &str) -> Result<(String, u16), String> {
    let rest = base_url
        .trim()
        .strip_prefix("http://")
        .ok_or_else(|| "Gateway URL must start with http://".to_string())?;
    let authority = rest.split('/').next().unwrap_or(rest);
    let (host, port) = authority
        .rsplit_once(':')
        .map(|(host, port)| {
            let parsed = port
                .parse::<u16>()
                .map_err(|_| "Gateway URL port must be a number".to_string())?;
            Ok::<_, String>((host.to_string(), parsed))
        })
        .unwrap_or_else(|| Ok((authority.to_string(), 80)))?;
    if !matches!(host.as_str(), "127.0.0.1" | "localhost") {
        return Err("Gateway URL must use localhost or 127.0.0.1".to_string());
    }
    Ok((host, port))
}

/// Current fd pressure (open/soft/hard) for the perf HUD's fd meter — the
/// on-demand reading beside the 60s `fd-telemetry.log` sampler. `None` where
/// the platform cannot count descriptors.
#[tauri::command]
fn fd_pressure() -> Option<fd::FdPressure> {
    fd::fd_pressure()
}

#[tauri::command]
fn choose_attachments() -> Result<Vec<String>, String> {
    let files = rfd::FileDialog::new()
        .set_title("Attach files to this message")
        .pick_files();
    Ok(files
        .unwrap_or_default()
        .iter()
        .map(|path| path.to_string_lossy().to_string())
        .collect())
}

/// Spool a pasted clipboard file into the session's upload directory and
/// return the absolute path. The composer's paste handler owns the clipboard
/// read; this is the write half — clipboard blobs have no filesystem path,
/// but the gateway's attachment ingest accepts any on-disk path and copies
/// uploads into the workspace with a workspace-relative reference, so a file
/// under `<project_root>/.oxmark/uploads/` is a valid handoff. Base64 keeps
/// the IPC payload compact (a pasted screenshot is 1–5 MB).
#[tauri::command]
fn save_clipboard_attachment(
    dir: String,
    filename: String,
    bytes_base64: String,
) -> Result<String, String> {
    write_clipboard_attachment(&dir, &filename, &bytes_base64)
        .map(|path| path.to_string_lossy().to_string())
        .map_err(|error| error.to_string())
}

/// The testable core of `save_clipboard_attachment`: decode, sanitize the
/// client-supplied name down to a bare filename, and write under `dir`
/// without clobbering an existing file (a multi-file paste can legitimately
/// contain two files with the same name).
fn write_clipboard_attachment(
    dir: &str,
    filename: &str,
    bytes_base64: &str,
) -> Result<std::path::PathBuf, String> {
    use base64::Engine as _;

    let bytes = base64::engine::general_purpose::STANDARD
        .decode(bytes_base64.as_bytes())
        .map_err(|error| format!("invalid base64 payload: {error}"))?;
    if bytes.is_empty() {
        return Err("attachment payload is empty".to_string());
    }

    // The name arrives from the webview and may carry path components or
    // control characters — reduce it to a single safe component.
    let raw_name = std::path::Path::new(filename)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("pasted-file");
    let sanitized: String = raw_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let safe_name = {
        let trimmed = sanitized.trim_matches('.').trim_matches('_');
        let fallback = "pasted-file";
        let mut name: String = trimmed.chars().take(80).collect();
        if name.is_empty() {
            name = fallback.to_string();
        }
        if !name.contains('.') {
            // The gateway classifies by extension; a nameless paste (some
            // screenshot clippers) gets .png so it still attaches as an image.
            name.push_str(".png");
        }
        name
    };

    let dir = std::path::Path::new(dir);
    std::fs::create_dir_all(dir)
        .map_err(|error| format!("failed to create {}: {error}", dir.display()))?;

    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let mut stored = dir.join(format!("{millis}-{safe_name}"));
    let mut suffix = 1;
    while stored.exists() {
        stored = dir.join(format!("{millis}-{suffix}-{safe_name}"));
        suffix += 1;
    }
    std::fs::write(&stored, &bytes)
        .map_err(|error| format!("failed to write {}: {error}", stored.display()))?;
    Ok(stored)
}

/// Reveal a path in the platform file manager (macOS `open -R`, Linux
/// `xdg-open`, Windows `explorer /select`) — the desktop's Show in Finder
/// bridge for the session workspace. Best-effort: an absent path or a
/// failing reveal returns an error the frontend toasts.
#[tauri::command]
fn reveal_in_finder(path: String) -> Result<(), String> {
    let path = std::path::PathBuf::from(&path);
    if !path.exists() {
        return Err(format!("Path does not exist: {}", path.display()));
    }
    let result = if cfg!(target_os = "macos") {
        std::process::Command::new("open")
            .arg("-R")
            .arg(&path)
            .status()
    } else if cfg!(target_os = "linux") {
        std::process::Command::new("xdg-open").arg(&path).status()
    } else if cfg!(target_os = "windows") {
        std::process::Command::new("explorer")
            .arg("/select,")
            .arg(&path)
            .status()
    } else {
        return Err("Reveal is not supported on this platform".to_string());
    };
    match result {
        Ok(status) if status.success() => Ok(()),
        Ok(_) => Err(format!("Failed to reveal {}", path.display())),
        Err(error) => Err(format!("Failed to reveal {}: {error}", path.display())),
    }
}

/// Open a URL in the operator's default browser — the Canvas panel's escape
/// hatch ("Open in Browser"): the in-app frame is a convenience, never a jail
/// . Scheme-gated to http/https so a crafted
/// `file:`/`custom-scheme:` URL can't ride the desktop's authority.
#[tauri::command]
fn open_in_browser(url: String) -> Result<(), String> {
    let trimmed = url.trim();
    let ok = trimmed.starts_with("http://") || trimmed.starts_with("https://");
    if !ok {
        return Err("Only http/https URLs can be opened".to_string());
    }
    let result = if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(trimmed).status()
    } else if cfg!(target_os = "linux") {
        std::process::Command::new("xdg-open").arg(trimmed).status()
    } else if cfg!(target_os = "windows") {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", trimmed])
            .status()
    } else {
        return Err("Opening a browser is not supported on this platform".to_string());
    };
    match result {
        Ok(status) if status.success() => Ok(()),
        Ok(_) => Err("Failed to open the browser".to_string()),
        Err(error) => Err(format!("Failed to open the browser: {error}")),
    }
}

/// Native folder picker for the "New Project" flow. Returns the chosen
/// absolute path, or `None` if the user cancelled. Mirrors `choose_attachments`
/// but uses `pick_folder()` instead of `pick_files()`.
#[tauri::command]
fn pick_project_folder(title: Option<String>) -> Result<Option<String>, String> {
    let folder = rfd::FileDialog::new()
        .set_title(title.as_deref().unwrap_or("Choose project folder"))
        .pick_folder();
    Ok(folder.map(|path| path.to_string_lossy().to_string()))
}

// ─── Embedded terminal (PTY) ────────────────────────────────────────────────
//
// A docked bottom panel with a real PTY, mirroring the IDE shape.
// Lives in the Tauri shell (not the gateway): the terminal is a developer
// convenience — you typing into a shell — not an agent capability, so it must
// not share a code path with the agent's sandboxed `process_exec`. The gateway
// stays the authenticated agent+ersistence boundary; the shell here is local
// and unrestricted, exactly like any external terminal you'd open.
//
// The PTY subsystem is four commands:
//   spawn_terminal  — open a pty + shell, stream Output/Exited/Error over a Channel
//   write_terminal  — keystrokes → pty stdin
//   resize_terminal — cols/rows → pty resize
//   kill_terminal   — tear down one session
// Plus a registry (State<Terminals>) keyed by id, cleaned up on app exit.

// ─── Gateway rebuild (dev-mode developer tool) ──────────────────────────────
//
// A button in the settings menu that runs `cargo build --release -p oxagent` and
// restarts the bundled gateway, so iterating on gateway Rust doesn't require
// leaving the app. Dev-only: in a packaged build there's no source tree to
// rebuild from, so the command refuses with a clear message and the frontend
// hides the button entirely (see `is_dev_build`).
//
// Future: the same affordance can trigger a release download (the auto-updater
// already handles the desktop binary via tauri-plugin-updater; the gateway
// binary would need its own download path). For now: local rebuild only.

/// Event surfaced to the frontend during a rebuild: live stdout/stderr lines
/// (so the user watches progress in a toast/panel) + a terminal success/fail.
#[derive(Clone, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum RebuildEvent {
    /// One line (or chunk) of cargo output.
    Output { text: String },
    /// Build finished. `success` is true on exit code 0.
    Finished { success: bool, code: Option<i32> },
    /// Couldn't even start the build (no cargo, not a dev build, etc.).
    Error { message: String },
}

/// True when the bundled binary is the dev fallback at
/// `<manifest>/../../target/release/oxagent` — i.e. the repo root and cargo are
/// available to rebuild from. Exposed to the frontend so it can show/hide the
/// "Rebuild Gateway" button; in a packaged build there's no source tree.
#[tauri::command]
fn is_dev_build() -> bool {
    dev_repo_root().is_some()
}

/// `OXAGENT_PORT` as u16, defaulting to the 18789 that both the gateway
/// config and this shell ship with. Lets an isolated dev instance
/// (`OXAGENT_CONFIG_DIR`, `npm run dev:isolated`) bind beside the installed
/// app instead of replacing its gateway on the default port.
fn dev_port() -> u16 {
    parse_port(std::env::var("OXAGENT_PORT").ok().as_deref())
}

fn parse_port(value: Option<&str>) -> u16 {
    value.and_then(|v| v.trim().parse().ok()).unwrap_or(18789)
}

/// Resolve the repo root from the bundled binary's manifest dir, mirroring the
/// discovery in `main()`. Returns None when the dev fallback path isn't the
/// active binary (packaged install) or the repo root can't be found.
fn dev_repo_root() -> Option<std::path::PathBuf> {
    let gateway_name = if cfg!(windows) {
        "oxagent.exe"
    } else {
        "oxagent"
    };
    let dev_binary = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/release")
        .join(gateway_name);
    if !dev_binary.is_file() {
        return None;
    }
    // manifest is apps/oxagent-desktop-tauri/src-tauri → repo root is three up.
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .ok()?;
    if !repo.join("Cargo.toml").is_file() {
        return None;
    }
    Some(repo)
}

/// Newest mtime among gateway source inputs: everything under `crates/`
/// (`.rs`/`.toml`) plus the workspace `Cargo.toml`/`Cargo.lock`. The
/// "does the built binary predate the code?" signal behind the settings
/// menu's stale hint. Frontend edits live in `apps/` — the vite dev server
/// hot-reloads those, so they don't belong in a gateway staleness check.
fn newest_source_mtime(crates_dir: &std::path::Path) -> Option<std::time::SystemTime> {
    let mut newest: Option<std::time::SystemTime> = None;
    let mut stack = vec![crates_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if file_type.is_dir() {
                stack.push(path);
                continue;
            }
            let is_source = path.extension().is_some_and(|ext| ext == "rs")
                || path.extension().is_some_and(|ext| ext == "toml");
            if is_source {
                if let Ok(mtime) = entry.metadata().and_then(|m| m.modified()) {
                    if newest.is_none_or(|current| mtime > current) {
                        newest = Some(mtime);
                    }
                }
            }
        }
    }
    newest
}

/// Freshness probe result: whether the built release gateway predates a
/// gateway source file, with the underlying mtimes (seconds since epoch) in
/// case the frontend wants to show ages.
#[derive(Clone, serde::Serialize)]
struct GatewayFreshness {
    stale: bool,
    binary_mtime_secs: Option<u64>,
    source_mtime_secs: Option<u64>,
}

/// Dev-only: does the built release gateway predate the newest gateway source
/// file? Using oxagent to edit oxagent means the running process can silently
/// predate the code it just wrote — this drives the "(source changed)" hint
/// on the Rebuild Gateway item. `None` when not a dev build (a packaged
/// install has no source tree to compare against).
#[tauri::command]
fn dev_gateway_freshness() -> Option<GatewayFreshness> {
    let repo = dev_repo_root()?;
    let gateway_name = if cfg!(windows) {
        "oxagent.exe"
    } else {
        "oxagent"
    };
    let binary_mtime = std::fs::metadata(repo.join("target/release").join(gateway_name))
        .and_then(|m| m.modified())
        .ok();
    let mut source_mtime = newest_source_mtime(&repo.join("crates"));
    for manifest in ["Cargo.toml", "Cargo.lock"] {
        if let Ok(mtime) = std::fs::metadata(repo.join(manifest)).and_then(|m| m.modified()) {
            if source_mtime.is_none_or(|current| mtime > current) {
                source_mtime = Some(mtime);
            }
        }
    }
    let stale = matches!((binary_mtime, source_mtime), (Some(b), Some(s)) if s > b);
    let secs = |t: Option<std::time::SystemTime>| {
        t.map(|t| {
            t.duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0)
        })
    };
    Some(GatewayFreshness {
        stale,
        binary_mtime_secs: secs(binary_mtime),
        source_mtime_secs: secs(source_mtime),
    })
}

/// Dev-only companion to `rebuild_gateway` without the cargo build: stop the
/// supervised gateway and re-spawn it from the bundled binary. Covers
/// restart-required changes that don't need a rebuild (config, prompts,
/// skills caches) and wedged-gateway recovery from the menu.
#[tauri::command]
async fn restart_gateway(manager: State<'_, GatewayManager>) -> Result<(), String> {
    manager.stop();
    manager.ensure_available("127.0.0.1", manager.port)
}

#[tauri::command]
async fn rebuild_gateway(
    manager: State<'_, GatewayManager>,
    on_event: tauri::ipc::Channel<RebuildEvent>,
) -> Result<(), String> {
    let Some(repo) = dev_repo_root() else {
        let msg = "Rebuild is only available in dev builds (the bundled binary must be the dev fallback at <repo>/target/release/oxagent).";
        let _ = on_event.send(RebuildEvent::Error {
            message: msg.to_string(),
        });
        return Err(msg.to_string());
    };

    let cargo = if cfg!(windows) { "cargo.exe" } else { "cargo" };
    let manifest_path = repo.join("Cargo.toml");

    let _ = on_event.send(RebuildEvent::Output {
        text: "$ cargo build --release -p oxagent\n".to_string(),
    });

    let mut child = std::process::Command::new(cargo)
        .arg("build")
        .arg("--release")
        .arg("-p")
        .arg("oxagent")
        .arg("--manifest-path")
        .arg(&manifest_path)
        .current_dir(&repo)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            let msg = format!("failed to spawn `cargo build`: {e}");
            let _ = on_event.send(RebuildEvent::Error {
                message: msg.clone(),
            });
            msg
        })?;

    // Drain stdout+stderr line-by-line. We merge them (cargo interleaves
    // compiler messages across both) and forward each line as an Output event.
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stdout_lines = read_lines_to_vec(stdout);
    let stderr_lines = read_lines_to_vec(stderr);

    // Interleave by reading both to completion is simplest for a one-shot
    // build; ordering is best-effort (compiler output isn't strictly ordered
    // across streams anyway). For a snappier UX we'd stream incrementally,
    // but a release build is dominated by the final link, not the output rate.
    let exit = child
        .wait()
        .map_err(|e| format!("cargo build wait failed: {e}"))?;
    // Each stream drained to a Vec<String> (one per line). Concatenate into a
    // single Output event per stream — the frontend shows the full text in a
    // progress panel, so per-line events aren't worth the channel churn.
    let stdout_text = stdout_lines
        .await
        .map_err(|e| format!("stdout drain: {e}"))?
        .map_err(|e| format!("stdout read: {e}"))?
        .join("");
    if !stdout_text.is_empty() {
        let _ = on_event.send(RebuildEvent::Output { text: stdout_text });
    }
    let stderr_text = stderr_lines
        .await
        .map_err(|e| format!("stderr drain: {e}"))?
        .map_err(|e| format!("stderr read: {e}"))?
        .join("");
    if !stderr_text.is_empty() {
        let _ = on_event.send(RebuildEvent::Output { text: stderr_text });
    }

    let success = exit.success();
    let code = exit.code();
    let _ = on_event.send(RebuildEvent::Finished { success, code });

    if !success {
        return Err(format!(
            "cargo build failed (exit code {:?}) — see output",
            code
        ));
    }

    // Restart the gateway so the freshly built binary is picked up. The
    // existing version-mismatch path in `ensure_available` would catch this on
    // the next request, but doing it explicitly here gives immediate feedback.
    let _ = on_event.send(RebuildEvent::Output {
        text: "\nBuild succeeded — restarting gateway…\n".to_string(),
    });
    manager.stop();
    // ensure_available re-spawns; poll the resolved port (OXAGENT_PORT
    // override or the 18789 default the config ships).
    manager.ensure_available("127.0.0.1", manager.port)?;
    let _ = on_event.send(RebuildEvent::Output {
        text: "Gateway restarted.\n".to_string(),
    });
    Ok(())
}

/// Read a process's stdout/stderr to a `Vec<String>` (one per line) on a
/// blocking thread. Returns the join handle so the caller can await it after
/// `child.wait()` completes.
fn read_lines_to_vec<R: std::io::Read + Send + 'static>(
    output: Option<R>,
) -> tauri::async_runtime::JoinHandle<std::io::Result<Vec<String>>> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut lines = Vec::new();
        let Some(mut out) = output else {
            return Ok(lines);
        };
        use std::io::BufRead;
        let reader = std::io::BufReader::new(&mut out);
        for line in reader.lines() {
            match line {
                Ok(l) => lines.push(format!("{l}\n")),
                Err(e) => return Err(e),
            }
        }
        Ok(lines)
    })
}

fn main() {
    let app = tauri::Builder::default()
        .setup(|app| {
            let resource_dir = app.path().resource_dir()?;
            // Windows executables carry the `.exe` suffix everywhere — the
            // packaged resource, the direct resource, and the dev fallback.
            let gateway_name = if cfg!(windows) {
                "oxagent.exe"
            } else {
                "oxagent"
            };
            let packaged = resource_dir.join("resources").join(gateway_name);
            let direct_resource = resource_dir.join(gateway_name);
            let repository = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../..")
                .join("target/release")
                .join(gateway_name);
            let binary = [packaged, direct_resource, repository]
                .into_iter()
                .find(|path| path.is_file())
                .ok_or("Bundled OxAgent gateway binary is missing")?;
            // Resolve the config dir the same way the gateway does
            // (OXAGENT_CONFIG_DIR, else dirs::config_dir() + "oxagent") so
            // the PID file path matches regardless of launcher. The gateway
            // child migrates a legacy `oxmark` dir to this name at boot, so
            // reads through the new path see the migrated state. Falls back
            // to a CWD-relative path if the OS doesn't expose a config dir
            // (extremely rare).
            let config_dir = match std::env::var_os("OXAGENT_CONFIG_DIR") {
                Some(dir) if !dir.is_empty() => PathBuf::from(dir),
                _ => dirs::config_dir()
                    .map(|d| d.join("oxagent"))
                    .unwrap_or_else(|| PathBuf::from(".")),
            };
            // Shell diagnostics + fd telemetry land next to gateway.log —
            // launchd discards this process's stderr, so the files are the
            // only readable trace of a shell-side failure.
            diagnostics::init_shell_log(&config_dir);
            // Raise the soft fd limit to the hard limit before anything opens:
            // the app inherits launchd's GUI soft limit (256), which a WebKit
            // host + tokio + PTYs + HTTP pools fit inside with little headroom
            // — the first slow leak then aborts the whole app on EMFILE the
            // moment any core needs a new descriptor. The same boot step the
            // gateway runs (`shared::fd`, mirrored in the fd module); the
            // readings persist to fd-telemetry.log so the next leak names
            // itself. Best-effort, never a boot failure.
            match fd::raise_nofile_to_hard() {
                Some((before, after)) => diagnostics::shell_log(&format!(
                    "shell.boot: file-descriptor soft limit raised to the hard limit \
                     soft_before={before} soft_after={after}"
                )),
                None => diagnostics::shell_log(
                    "shell.boot: could not raise the file-descriptor soft limit \
                     (continuing with the inherited limit)",
                ),
            }
            if let Some(pressure) = fd::fd_pressure() {
                diagnostics::shell_log(&format!(
                    "shell.boot: file-descriptor baseline open={} soft={} hard={}",
                    pressure.open, pressure.soft, pressure.hard
                ));
            }
            diagnostics::spawn_fd_sampler(config_dir.clone());
            // The memory curve beside the fd one: the WebKit helpers'
            // footprints every 60s, with a marker line per recycle.
            webview_memory::spawn_webview_memory_sampler(config_dir.clone());
            // Client mode persists across launches via the config-dir files;
            // load the pair before the dir moves into the manager.
            let remote_target = client_mode::RemoteTarget::load(&config_dir);
            let manager = GatewayManager {
                binary,
                config_dir,
                port: dev_port(),
                child: Arc::new(Mutex::new(None)),
                stderr: Arc::new(Mutex::new(String::new())),
                supervisor: Arc::new(Mutex::new(())),
                ready: Arc::new(AtomicBool::new(false)),
                stopped: Arc::new(AtomicBool::new(false)),
                spawn_breaker: Arc::new(Mutex::new(manager::SpawnBreaker::default())),
                http: build_http_client()?,
                stream_http: build_stream_http_client()?,
                remote: Arc::new(Mutex::new(remote_target)),
            };
            // Bring the gateway up at startup, but never hard-fail the
            // window: a foreign gateway squatting the port (or any boot
            // error) surfaces per-request through `state.error` with the
            // fix spelled out — a blank window with no diagnostic helps
            // nobody. setup() runs before the webview exists, so failing
            // here would quit with no UI at all.
            if let Err(error) = manager.ensure_available("127.0.0.1", manager.port) {
                diagnostics::shell_log(&format!("gateway startup deferred: {error}"));
            }
            // The shell-side liveness watch: the only recovery path that
            // works with the window hidden (overnight loops) and the only
            // one that can recycle a live-but-wedged child. Spawns after the
            // boot ensure so its first probe sees the settled state.
            gateway_watch::spawn_gateway_watch(manager.clone());
            app.manage(manager);
            app.manage(std::sync::Arc::new(crate::events::StreamRegistry::default()));
            app.manage(Terminals::default());
            // Mark isolated-profile runs in the window title so a dev
            // instance is distinguishable from the installed app at a glance.
            if std::env::var_os("OXAGENT_CONFIG_DIR").is_some() {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.set_title("OxAgent — dev");
                }
            }
            Ok(())
        })
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_stt::init())
        .invoke_handler(tauri::generate_handler![
            gateway_request,
            gateway_auth_token,
            fd_pressure,
            choose_attachments,
            save_clipboard_attachment,
            write_clipboard,
            reveal_in_finder,
            open_in_browser,
            capture_app_viewport,
            recycle_web_content_process,
            webcontent_footprint_bytes,
            pick_project_folder,
            stream_agent_activity,
            stream_oxloop_events,
            swarm_subscribe,
            router_subscribe,
            goal_subscribe,
            spawn_terminal,
            write_terminal,
            resize_terminal,
            kill_terminal,
            is_dev_build,
            rebuild_gateway,
            restart_gateway,
            dev_gateway_freshness,
            remote_pairing_info,
            set_pairing_address,
            set_remote_broadcast,
            set_gateway_tls,
            verify_pairing_reachability,
            rotate_gateway_token,
            client_status,
            client_connect,
            client_disconnect,
            haptic_tick
        ])
        .build(tauri::generate_context!())
        .expect("failed to build OxMark desktop");
    app.run(|app, event| {
        if matches!(event, tauri::RunEvent::Exit) {
            app.state::<GatewayManager>().stop();
            // Kill any live terminal sessions so no shell outlives the window.
            app.state::<Terminals>().kill_all();
        }
    });
}
