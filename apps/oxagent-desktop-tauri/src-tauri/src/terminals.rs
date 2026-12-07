//! The integrated terminal: shell resolution, the spawn/write/resize/
//! kill commands, and the session registry they share.

use tauri::State;

/// One live terminal session: the writer half of the pty (for keystrokes +
/// resize) and the child handle (for kill + exit-status harvest). portable-pty
/// returns its own `Child` trait object (not `std::process::Child`), so the
/// field is `Box<dyn portable_pty::Child>`.
struct TerminalSession {
    writer: Box<dyn std::io::Write + Send>,
    master: Box<dyn portable_pty::MasterPty + Send>,
    child: Option<Box<dyn portable_pty::Child + Send + Sync>>,
}

/// One terminal-related event forwarded to the frontend over a Tauri Channel.
/// `id` is the terminal session id (returned by `spawn_terminal`); the frontend
/// routes events to the right xterm instance by id.
#[derive(Clone, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum TerminalEvent {
    /// Bytes the shell wrote to stdout/stderr. The frontend writes them
    /// verbatim into xterm (`term.write(bytes)`).
    Output { id: String, bytes: Vec<u8> },
    /// The child shell exited with this code. The frontend renders an
    /// `[exit N]` marker and marks the session closed.
    Exited { id: String, code: Option<i32> },
    /// PTY spawn or I/O failure. Surfaced inline so the user sees the cause
    /// rather than a silent dead panel.
    Error { id: String, message: String },
}
/// Registry of live terminal sessions, held as Tauri managed state.
#[derive(Default)]
pub(crate) struct Terminals(std::sync::Mutex<std::collections::HashMap<String, TerminalSession>>);

impl Terminals {
    /// Kill every session. Called on app exit so no shell outlives the window.
    pub(crate) fn kill_all(&self) {
        let mut map = match self.0.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        for (_, mut session) in map.drain() {
            if let Some(child) = session.child.as_mut() {
                let _ = child.kill();
                let _ = child.wait();
            }
            // Dropping master/writer closes the pty fds.
        }
    }
}

/// Resolve the shell binary: explicit arg → `$SHELL` → platform default.
/// Falls back to `sh` on Unix and `cmd.exe` on Windows so a missing env var
/// doesn't leave the panel dead.
fn resolve_shell(explicit: Option<&str>) -> String {
    if let Some(s) = explicit {
        if !s.is_empty() {
            return s.to_string();
        }
    }
    if let Ok(shell) = std::env::var("SHELL") {
        if !shell.is_empty() {
            return shell;
        }
    }
    if cfg!(windows) {
        "cmd.exe".to_string()
    } else {
        "sh".to_string()
    }
}

/// Classic pty fallbacks, used only when the frontend can't report the grid.
const DEFAULT_PTY_COLS: u16 = 80;
const DEFAULT_PTY_ROWS: u16 = 24;

/// The `TERM` a pty child should run under.
///
/// A shell's line editor sizes and positions every redraw from terminfo. The
/// desktop app is normally launched from Finder, where `TERM` is unset, and a
/// dev launch inherits whatever the terminal had (often `dumb`). Under either,
/// zsh's line editor writes the command line for a terminal that does not
/// exist: the typed line comes back with phantom duplicate letters while the
/// command itself runs correctly. xterm.js implements the `xterm-256color`
/// description, so that is the fallback; a real inherited type wins.
fn terminal_term_from(inherited: Option<&str>) -> String {
    const FALLBACK: &str = "xterm-256color";
    match inherited.map(str::trim) {
        Some(value) if !value.is_empty() && !is_degraded_term(value) => value.to_string(),
        _ => FALLBACK.to_string(),
    }
}

/// Terminal types that describe no cursor addressing at all — a child running
/// under one cannot redraw its own line.
fn is_degraded_term(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "dumb" | "unknown"
    )
}
/// A pty narrower or shorter than this has no room for a cursor cell; the
/// kernel would then place the cursor outside every line it draws.
const MIN_PTY_AXIS: u16 = 2;

/// One pty dimension: the frontend's value when it is usable, the fallback
/// otherwise.
fn pty_axis(value: Option<u16>, fallback: u16) -> u16 {
    match value {
        Some(v) if v >= MIN_PTY_AXIS => v,
        _ => fallback,
    }
}

/// The grid the pty opens at. The viewport is the authority: xterm fits
/// itself to the panel before it spawns the shell, so the shell must be told
/// that grid from the first byte. A pty left on the 80x24 default while the
/// terminal renders ~130 columns makes the line editor wrap its prompt and
/// echoed line against a width the screen does not have — zle's redraws land
/// on the wrong rows and the command line garbles into the prompt.
fn pty_size(cols: Option<u16>, rows: Option<u16>) -> portable_pty::PtySize {
    portable_pty::PtySize {
        cols: pty_axis(cols, DEFAULT_PTY_COLS),
        rows: pty_axis(rows, DEFAULT_PTY_ROWS),
        pixel_width: 0,
        pixel_height: 0,
    }
}

#[tauri::command]
pub(crate) async fn spawn_terminal(
    terminals: State<'_, Terminals>,
    on_event: tauri::ipc::Channel<TerminalEvent>,
    cwd: Option<String>,
    shell: Option<String>,
    cols: Option<u16>,
    rows: Option<u16>,
) -> Result<String, String> {
    use portable_pty::{CommandBuilder, NativePtySystem, PtySystem};

    let pty_system = NativePtySystem::default();
    let pair = pty_system
        .openpty(pty_size(cols, rows))
        .map_err(|e| format!("openpty failed: {e}"))?;

    let shell_bin = resolve_shell(shell.as_deref());
    let mut cmd = CommandBuilder::new(&shell_bin);
    // The pty child needs a terminal type it can actually address the screen
    // with; see `terminal_term_from`. Without it, the shell's line editor
    // renders the typed line for a different kind of terminal and the command
    // line comes out with phantom duplicate letters.
    let term = terminal_term_from(std::env::var("TERM").ok().as_deref());
    cmd.env("TERM", &term);
    cmd.env("COLORTERM", "truecolor");
    cmd.env("TERM_PROGRAM", "OxAgent");
    // Interactive shells want a pty as stdin/stdout; portable-pty handles that.
    // Default cwd: the requested dir, else home, else current dir.
    let cwd_path = cwd
        .filter(|c| !c.is_empty() && std::path::Path::new(c).is_dir())
        .or_else(|| dirs::home_dir().map(|p| p.to_string_lossy().into_owned()));
    if let Some(cwd) = cwd_path {
        cmd.cwd(cwd);
    }

    let child = pair
        .slave
        .spawn_command(cmd)
        .map_err(|e| format!("spawn shell `{shell_bin}` failed: {e}"))?;

    // Take the reader before we move the master into the registry; the reader
    // task owns the stdout drain. The slave is dropped per portable-pty's
    // recommended pattern (closing the slave signals EOF to the child).
    let mut reader = pair
        .master
        .try_clone_reader()
        .map_err(|e| format!("clone pty reader failed: {e}"))?;
    drop(pair.slave);

    let id = {
        // Simple unique id without pulling in the uuid crate (the Tauri shell
        // stays minimal). Process-wide counter + pid is unique enough for
        // session ids that live only as long as the window.
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        format!("term-{}-{}", std::process::id(), n)
    };
    let writer = pair
        .master
        .take_writer()
        .map_err(|e| format!("take pty writer failed: {e}"))?;

    {
        let mut map = terminals
            .0
            .lock()
            .map_err(|e| format!("terminal registry lock poisoned: {e}"))?;
        map.insert(
            id.clone(),
            TerminalSession {
                writer,
                master: pair.master,
                child: Some(child),
            },
        );
    }

    let session_id = id.clone();
    let on_event_for_read = on_event.clone();
    // Background task: drain pty stdout into Output events until EOF, then emit
    // Exited. The entire read loop runs in a single blocking task because
    // portable-pty's reader is a blocking std::io::Read — spawning a new
    // blocking task per read (the prior shape) would move the reader on the
    // first iteration. The Channel is Send+Sync, so we can send from inside
    // the blocking task directly. Bounded reads (8 KiB) keep latency low.
    tauri::async_runtime::spawn_blocking(move || {
        use std::io::Read;
        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break, // EOF — child closed stdout
                Ok(n) => {
                    let _ = on_event_for_read.send(TerminalEvent::Output {
                        id: session_id.clone(),
                        bytes: buf[..n].to_vec(),
                    });
                }
                Err(e) => {
                    let _ = on_event_for_read.send(TerminalEvent::Error {
                        id: session_id.clone(),
                        message: format!("pty read failed: {e}"),
                    });
                    break;
                }
            }
        }
        // EOF means the shell exited. Emit Exited (code unknown here — the
        // child handle lives in the registry, and harvesting it from this
        // blocking task would require a channel back. The common case — user
        // types `exit` — works because EOF and child exit are simultaneous.)
        let _ = on_event_for_read.send(TerminalEvent::Exited {
            id: session_id,
            code: None,
        });
    });

    Ok(id)
}

#[tauri::command]
pub(crate) async fn write_terminal(
    terminals: State<'_, Terminals>,
    id: String,
    bytes: Vec<u8>,
) -> Result<(), String> {
    let mut map = terminals
        .0
        .lock()
        .map_err(|e| format!("terminal registry lock poisoned: {e}"))?;
    let session = map
        .get_mut(&id)
        .ok_or_else(|| format!("unknown terminal id: {id}"))?;
    // PTY writes must flush — a line of input the shell never sees is the
    // worst-case UX (keystrokes that do nothing).
    use std::io::Write;
    session
        .writer
        .write_all(&bytes)
        .map_err(|e| format!("pty write failed: {e}"))?;
    session
        .writer
        .flush()
        .map_err(|e| format!("pty flush failed: {e}"))?;
    Ok(())
}

#[tauri::command]
pub(crate) async fn resize_terminal(
    terminals: State<'_, Terminals>,
    id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    let mut map = terminals
        .0
        .lock()
        .map_err(|e| format!("terminal registry lock poisoned: {e}"))?;
    let session = map
        .get_mut(&id)
        .ok_or_else(|| format!("unknown terminal id: {id}"))?;
    session
        .master
        .resize(portable_pty::PtySize {
            // A fit measured while the panel is collapsed can report a
            // degenerate axis; the pty keeps at least one cursor cell.
            rows: rows.max(MIN_PTY_AXIS),
            cols: cols.max(MIN_PTY_AXIS),
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| format!("pty resize failed: {e}"))?;
    Ok(())
}

#[tauri::command]
pub(crate) async fn kill_terminal(
    terminals: State<'_, Terminals>,
    id: String,
) -> Result<(), String> {
    let mut map = terminals
        .0
        .lock()
        .map_err(|e| format!("terminal registry lock poisoned: {e}"))?;
    if let Some(mut session) = map.remove(&id) {
        if let Some(child) = session.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        // Drop closes the pty fds.
        drop(session);
        Ok(())
    } else {
        // Already gone — not an error, idempotent like GatewayManager::stop.
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pty_child_gets_a_terminal_type_it_can_address_the_screen_with() {
        // Finder-launched app: no TERM at all, and a dev launch often carries
        // `dumb`. Both leave the shell's line editor drawing for a terminal
        // that does not exist (the duplicate-letter bug), so both fall back.
        assert_eq!(terminal_term_from(None), "xterm-256color");
        assert_eq!(terminal_term_from(Some("")), "xterm-256color");
        assert_eq!(terminal_term_from(Some("   ")), "xterm-256color");
        assert_eq!(terminal_term_from(Some("dumb")), "xterm-256color");
        assert_eq!(terminal_term_from(Some("DUMB")), "xterm-256color");
        assert_eq!(terminal_term_from(Some("unknown")), "xterm-256color");
        // A real inherited type is the operator's own choice of terminal.
        assert_eq!(terminal_term_from(Some("xterm-256color")), "xterm-256color");
        assert_eq!(
            terminal_term_from(Some("screen-256color")),
            "screen-256color"
        );
        assert_eq!(terminal_term_from(Some(" tmux-256color ")), "tmux-256color");
    }

    #[test]
    fn pty_opens_on_the_grid_the_viewport_reports() {
        // The width the bug report showed: the terminal rendered ~130 columns
        // while the shell was told 80, so every prompt redraw wrapped against
        // the wrong width and painted over the line above it.
        let size = pty_size(Some(132), Some(41));
        assert_eq!((size.cols, size.rows), (132, 41));
    }

    #[test]
    fn pty_falls_back_to_80x24_when_the_viewport_reports_nothing() {
        let size = pty_size(None, None);
        assert_eq!((size.cols, size.rows), (80, 24));
    }

    #[test]
    fn pty_rejects_degenerate_axes() {
        // A fit measured on a collapsed panel can yield 0/1; a pty that narrow
        // has no cell for the cursor, so the fallback applies per axis.
        let degraded = pty_size(Some(0), Some(1));
        assert_eq!((degraded.cols, degraded.rows), (80, 24));
        let mixed = pty_size(Some(120), Some(1));
        assert_eq!((mixed.cols, mixed.rows), (120, 24));
    }
}
