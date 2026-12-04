//! Parent-process watchdog.
//!
//! `gateway start --parent-pid <PID>` opts a gateway into dying with its
//! launcher. The desktop app passes its own PID: its normal quit already kills
//! the child (SIGKILL via the child handle + SIGTERM via the PID file), but a
//! force-quit or crash runs neither — without the watchdog the gateway would be
//! orphaned (reparented to launchd) and keep serving indefinitely. The gateway
//! owns its lifecycle identity (the PID-file precedent), so the watchdog lives
//! here rather than in a wrapper process the launcher has to shepherd.
//!
//! The watch is a poll loop, not an edge-triggered wait: macOS has no
//! `PR_SET_PDEATHSIG`, the stdin pipe is `Stdio::null()` in the desktop spawn,
//! and kqueue `EVFILT_PROC` would be macOS-only unsafe libc for what a cheap
//! 3-second `kill(pid, 0)` achieves on every platform.

use std::time::Duration;
use tokio::sync::oneshot;
use tracing::info;

/// How often the watchdog polls the watched PID. The first `interval` tick is
/// immediate, so an already-dead parent (launcher died between spawn and watch
/// start) is caught on the first poll.
const WATCH_INTERVAL: Duration = Duration::from_secs(3);

/// Arm the parent watchdog with the production poll interval. `None` (no
/// `--parent-pid`) disables it — CLI, terminal, and daemon launches stay
/// launcher-agnostic. The returned receiver resolves once the watched process
/// is gone.
pub(crate) fn spawn_parent_watch(parent_pid: Option<u32>) -> Option<oneshot::Receiver<()>> {
    spawn_parent_watch_every(parent_pid, WATCH_INTERVAL)
}

/// Test-visible core: same watch with a caller-chosen poll interval.
fn spawn_parent_watch_every(
    parent_pid: Option<u32>,
    interval: Duration,
) -> Option<oneshot::Receiver<()>> {
    let pid = parent_pid?;
    let (tx, rx) = oneshot::channel();
    // Re-parenting guard against PID reuse: if the watched PID is our direct
    // parent, its death always re-parents us (to launchd, init, or a subreaper)
    // — a change `kill(pid, 0)` can never observe once a new process has taken
    // the dead parent's PID. Only armed when the launcher spawned us directly,
    // which is exactly the desktop case this watch exists for.
    #[cfg(unix)]
    let watched_direct_parent = std::os::unix::process::parent_id() == pid;
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        loop {
            ticker.tick().await;
            #[cfg(unix)]
            let gone = !parent_alive(pid)
                || (watched_direct_parent && std::os::unix::process::parent_id() != pid);
            #[cfg(windows)]
            let gone = !parent_alive(pid);
            if gone {
                info!(pid, "Watched parent process exited; shutting down gateway");
                let _ = tx.send(());
                return;
            }
        }
    });
    Some(rx)
}

/// Whether a process with this PID exists and is running.
#[cfg(unix)]
fn parent_alive(pid: u32) -> bool {
    // SAFETY: kill(2) with signal 0 performs only the permission/existence
    // check — no signal is ever delivered.
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        return true;
    }
    // EPERM means the process exists but is owned by another user: alive.
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Whether a process with this PID exists and is running. Raw kernel32 FFI —
/// pulling a windows-sys dependency for three calls isn't worth the surface.
#[cfg(windows)]
fn parent_alive(pid: u32) -> bool {
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(desired_access: u32, inherit_handle: i32, process_id: u32) -> isize;
        fn WaitForSingleObject(handle: isize, milliseconds: u32) -> u32;
        fn CloseHandle(handle: isize) -> i32;
    }

    // SAFETY: scalar arguments in, scalar result out; the handle is closed
    // before returning and never escapes this function.
    unsafe {
        let handle = OpenProcess(SYNCHRONIZE, 0, pid);
        if handle == 0 {
            // No such process (or inaccessible — for a same-user parent that
            // means gone).
            return false;
        }
        // A zero-timeout wait reports WAIT_TIMEOUT while the process runs.
        let state = WaitForSingleObject(handle, 0);
        let _ = CloseHandle(handle);
        state == WAIT_TIMEOUT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_pid_disables_the_watch() {
        assert!(spawn_parent_watch_every(None, Duration::from_millis(10)).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn alive_for_current_process() {
        assert!(parent_alive(std::process::id()));
    }

    #[cfg(unix)]
    #[test]
    fn dead_pid_reports_not_alive() {
        // PID 999_999 is virtually guaranteed not to exist (same convention
        // as the desktop shell's is_pid_running tests).
        assert!(!parent_alive(999_999));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn watch_fires_when_watched_process_is_already_dead() {
        // Spawn a child that exits immediately, reap it, then arm the watch on
        // its PID. The first poll (interval's immediate tick) must fire.
        let mut child = std::process::Command::new("sleep")
            .arg("0")
            .spawn()
            .expect("spawn sleep");
        let pid = child.id();
        child.wait().expect("wait sleep");
        let rx = spawn_parent_watch_every(Some(pid), Duration::from_millis(20))
            .expect("watch armed for a dead pid");
        tokio::time::timeout(Duration::from_secs(2), rx)
            .await
            .expect("watch must fire for a dead process")
            .expect("sender dropped without sending");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn watch_stays_silent_while_watched_process_lives() {
        // Watch our own PID (definitely alive) across several fast ticks —
        // the receiver must not resolve within the window.
        let rx = spawn_parent_watch_every(Some(std::process::id()), Duration::from_millis(25))
            .expect("watch armed");
        let fired = tokio::time::timeout(Duration::from_millis(120), rx).await;
        assert!(
            fired.is_err(),
            "watch must not fire while the watched process lives"
        );
    }

    #[cfg(windows)]
    #[test]
    fn alive_for_current_process() {
        assert!(parent_alive(std::process::id()));
    }

    #[cfg(windows)]
    #[test]
    fn bogus_pid_reports_not_alive() {
        assert!(!parent_alive(9_999_999));
    }
}
