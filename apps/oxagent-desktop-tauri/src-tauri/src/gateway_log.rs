//! Gateway child log capture: the best-effort rotating file sink for
//! stderr, the stderr pump thread body, and the startup-failure context
//! renderer that turns a captured buffer into a diagnosable message.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

/// Best-effort rotating file sink for the gateway child's stderr.
///
/// The in-memory `stderr` buffer exists to surface *startup* failures in the
/// spawn error message; it is capped at 64 KiB and dies with the app, so a
/// mid-session gateway failure (an aborted run task, a provider error before
/// any run row exists) left no on-disk trace to diagnose. Every chunk the pump
/// thread reads is teed into `<config_dir>/gateway.log`, rolled to
/// `gateway.log.1` past [`GATEWAY_LOG_MAX_BYTES`] (one previous generation
/// kept). All I/O is best-effort: an unwritable config dir must never break
/// the gateway spawn path — the file simply stays absent.
pub(crate) struct GatewayLogWriter {
    path: PathBuf,
    file: Option<std::fs::File>,
    written: u64,
    max_bytes: u64,
}

/// Roll-over threshold for the active gateway.log. 4 MiB keeps days of
/// gateway-side tracing on disk while bounding the config dir's footprint.
const GATEWAY_LOG_MAX_BYTES: u64 = 4 * 1024 * 1024;

impl GatewayLogWriter {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self {
            path,
            file: None,
            written: 0,
            max_bytes: GATEWAY_LOG_MAX_BYTES,
        }
    }

    /// A writer with a non-default roll threshold — the shell's own sinks
    /// (`shell.log`, `fd-telemetry.log`) are far sparser than gateway stderr.
    pub(crate) fn with_max_bytes(path: PathBuf, max_bytes: u64) -> Self {
        Self {
            path,
            file: None,
            written: 0,
            max_bytes,
        }
    }

    /// Append raw bytes, lazily opening the log and rolling it over once the
    /// active file has reached `max_bytes` (checked before each write, so the
    /// file never exceeds one chunk past the threshold).
    pub(crate) fn append(&mut self, bytes: &[u8]) {
        if self.file.is_none() && !self.open() {
            return;
        }
        if self.written >= self.max_bytes {
            self.roll();
            if !self.open() {
                return;
            }
        }
        let Some(file) = self.file.as_mut() else {
            return;
        };
        if file.write_all(bytes).is_ok() {
            self.written += bytes.len() as u64;
        } else {
            // Drop the handle and let the next chunk retry the open — a
            // transient failure (file rolled away externally, disk full)
            // shouldn't permanently silence the log.
            self.file = None;
        }
    }

    fn open(&mut self) -> bool {
        match std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            Ok(file) => {
                self.written = file.metadata().map(|meta| meta.len()).unwrap_or(0);
                self.file = Some(file);
                true
            }
            Err(_) => false,
        }
    }

    /// Rename the active log to `<name>.1`, replacing any previous generation.
    /// Returns true when the current file was moved out of the way.
    fn roll(&mut self) -> bool {
        self.file = None;
        let mut rolled = self.path.clone().into_os_string();
        rolled.push(".1");
        std::fs::rename(&self.path, PathBuf::from(rolled)).is_ok()
    }
}

pub(crate) fn capture_stderr(
    mut stderr: std::process::ChildStderr,
    buffer: Arc<Mutex<String>>,
    mut log: GatewayLogWriter,
) {
    let mut chunk = [0u8; 1024];
    loop {
        match stderr.read(&mut chunk) {
            Ok(0) => break,
            // A transient read error must not break the loop: dropping the
            // read end turns every later stderr write in the gateway into
            // EPIPE, and the gateway's own print paths panic on EPIPE and
            // abort the process (panic = "abort"). Back off briefly and keep
            // draining; the child's exit (EOF) is what ends this loop.
            Err(_) => {
                std::thread::sleep(std::time::Duration::from_millis(50));
                continue;
            }
            Ok(n) => {
                // Tee the raw bytes to the persisted log before the lossy
                // UTF-8 conversion — tracing lines and panic output are ASCII
                // in practice, but the file should hold exactly what the
                // gateway wrote.
                log.append(&chunk[..n]);
                let text = String::from_utf8_lossy(&chunk[..n]);
                if let Ok(mut buf) = buffer.lock() {
                    buf.push_str(&text);
                    // Keep both the head and the tail: the head carries the
                    // startup error (often the first lines printed), while the
                    // tail carries the most recent activity. Dropping only the
                    // middle keeps diagnostics from a long-running session
                    // bounded without losing the failure context we actually
                    // want to surface.
                    const MAX_CAPTURED: usize = 64 * 1024;
                    if buf.len() > MAX_CAPTURED {
                        const KEEP: usize = MAX_CAPTURED / 2;
                        let head: String = buf.chars().take(KEEP).collect();
                        let tail: String = buf.chars().skip(buf.chars().count() - KEEP).collect();
                        *buf = format!("{head}\n…[truncated]…\n{tail}");
                    }
                }
            }
        }
    }
}

pub(crate) fn startup_failure_context(buffer: &Arc<Mutex<String>>) -> String {
    let text = buffer.lock().map(|buf| buf.clone()).unwrap_or_default();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        String::new()
    } else {
        let suffix = trimmed
            .chars()
            .rev()
            .take(1024)
            .collect::<String>()
            .chars()
            .rev()
            .collect::<String>();
        format!(": {suffix}")
    }
}
