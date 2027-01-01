//! Native clipboard writes for the desktop copy actions.
//!
//! The webview's async clipboard API is not a dependable write path in the
//! packaged app: `navigator.clipboard.writeText` is refused inside the app's
//! WKWebView, so the code-block Copy button raised "Couldn't copy to
//! clipboard." on every click while the drill harness — Chromium with the
//! clipboard permission granted — stayed green. Copy actions therefore write
//! the OS pasteboard through this command instead: the platform's own
//! pasteboard tool, run in its own process. That is immune to the webview's
//! permission policy and keeps NSPasteboard access off a worker thread.

use std::io::Write;
use std::process::{Command, Stdio};

/// The pasteboard writers, in preference order — the first one that starts,
/// accepts the text, and exits cleanly wins. macOS names the absolute path
/// because that binary is a system invariant; the Linux entries resolve
/// through `PATH` (a Wayland session has `wl-copy`, an X11 session `xclip`).
#[cfg(target_os = "macos")]
pub(crate) const WRITERS: &[(&str, &[&str])] = &[("/usr/bin/pbcopy", &[])];
#[cfg(target_os = "linux")]
pub(crate) const WRITERS: &[(&str, &[&str])] = &[
    ("wl-copy", &["--type", "text/plain"]),
    ("xclip", &["-selection", "clipboard"]),
];
#[cfg(target_os = "windows")]
pub(crate) const WRITERS: &[(&str, &[&str])] = &[("clip", &[])];
#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
pub(crate) const WRITERS: &[(&str, &[&str])] = &[];

/// Write `text` to the OS pasteboard. An `Err` names the last writer's
/// failure so the renderer can surface it and fall back.
#[tauri::command]
pub(crate) fn write_clipboard(text: String) -> Result<(), String> {
    write_text(&text, WRITERS)
}

/// Try each writer in order and report the last failure — an unconfigured
/// platform, a missing tool, and a tool that exits non-zero are all just
/// "this writer did not take the text".
pub(crate) fn write_text(text: &str, writers: &[(&str, &[&str])]) -> Result<(), String> {
    let mut last = "no pasteboard writer is configured on this platform".to_string();
    for (program, args) in writers {
        match write_via(program, args, text) {
            Ok(()) => return Ok(()),
            Err(error) => last = error,
        }
    }
    Err(last)
}

/// Pipe `text` into one writer's stdin and wait for it. The child's stdin is
/// closed before the wait, so `pbcopy`-style readers see EOF and exit instead
/// of holding the pipe open.
fn write_via(program: &str, args: &[&str], text: &str) -> Result<(), String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("could not start {program}: {error}"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| format!("{program} has no stdin"))?;
    // Read exit status before reporting a write error: a writer that exits
    // non-zero without reading closes the pipe first, and the caller wants
    // the exit status (and fallback order), not the BrokenPipe race.
    let written = stdin.write_all(text.as_bytes());
    drop(stdin);
    let status = child
        .wait()
        .map_err(|error| format!("{program} did not exit: {error}"))?;
    if !status.success() {
        return Err(format!("{program} exited with {status}"));
    }
    written.map_err(|error| format!("could not write to {program}: {error}"))
}
