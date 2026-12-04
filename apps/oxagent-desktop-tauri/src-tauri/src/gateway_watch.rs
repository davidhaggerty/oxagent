//! Shell-side gateway liveness watch.
//!
//! Every other recovery path for a dead or wedged gateway child needs a
//! frontend request to re-enter `ensure_available` — and the webview's health
//! poll skips itself while its window is hidden, so an overnight run (the
//! window left in the background, the operator asleep) sits next to a frozen
//! gateway until morning. A child that is alive but wedged is worse than a
//! dead one: `spawn_and_wait` refuses to spawn while the handle lives, so
//! even visible, on-demand requests time out against a runtime that will
//! never answer (live 2026-10-20: the gateway froze mid-run at 21:37, the
//! shell sat beside it for 9.5 h, three sessions locked at `running`).
//!
//! This watch closes both gaps from the shell, independent of webview
//! visibility: probe `/health` on a slow interval, and once the miss budget
//! is spent, recycle — terminate a wedged child (TERM, bounded SIGKILL
//! escalation, same as app-exit teardown), clear the handle, and respawn
//! through `ensure_available` so the spawn breaker still bounds a child that
//! keeps dying at startup. A listener that IS answering is left entirely
//! alone: adoption and foreign-gateway replacement stay on the request path,
//! where the authentication context lives.
//!
//! Before the kill, a wedged child gets its stacks captured (macOS `sample`)
//! to `gateway-hang-<ts>.txt` beside `gateway.log` — a runtime-wide hang's
//! blocked-thread evidence dies with the process, and the 2026-10-20 wedge
//! shipped no crash report, no core, and no stack, leaving the lock unnamed.

use std::thread;
use std::time::Duration;

use crate::manager::{gateway_available, GatewayManager};

/// Cadence of the liveness probe. Slow on purpose: the request path heals a
/// dead gateway in milliseconds when anyone is looking, so this loop only
/// ever pays off when nobody is — a 15 s cadence bounds an overnight outage
/// to about a minute for the cost of one loopback HEAD-equivalent per tick.
const WATCH_INTERVAL: Duration = Duration::from_secs(15);

/// Consecutive missed probes before a recycle. Three ticks ≈ 45 s of
/// unreachability — long enough that a busy gateway between SSE frames or a
/// restart-in-flight never trips it, short enough that an overnight wedge
/// costs the loop minutes, not the rest of the night.
const WATCH_MISS_BUDGET: u32 = 3;

/// What one watch tick does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WatchStep {
    /// Nothing to supervise (client mode, app teardown) or the gateway is
    /// answering — the miss streak resets either way.
    Clear,
    /// Unreachable, streak not yet spent — count it and look again.
    Count,
    /// Miss budget spent — recycle the child and respawn.
    Recycle,
}

/// Pure core of the tick, the unit under test: client mode and teardown
/// always stand down (the watch supervises only this app's own child),
/// a reachable gateway always clears, and only a sustained streak recycles.
fn watch_step(reachable: bool, misses: u32, client_mode: bool, stopped: bool) -> WatchStep {
    if client_mode || stopped {
        return WatchStep::Clear;
    }
    if reachable {
        return WatchStep::Clear;
    }
    if misses + 1 >= WATCH_MISS_BUDGET {
        WatchStep::Recycle
    } else {
        WatchStep::Count
    }
}

/// Arm the gateway watch for the life of the process. Daemon-thread shape,
/// same as the fd sampler: the loop owns nothing but its miss counter, every
/// shared touch goes through the manager's own locks, and teardown is the
/// `stopped` flag the exit path already sets.
pub(crate) fn spawn_gateway_watch(manager: GatewayManager) {
    thread::spawn(move || {
        let mut misses: u32 = 0;
        loop {
            thread::sleep(WATCH_INTERVAL);
            let client_mode = manager.remote_target().is_some();
            let stopped = manager.stopped.load(std::sync::atomic::Ordering::SeqCst);
            let reachable = !client_mode && gateway_available("127.0.0.1", manager.port);
            match watch_step(reachable, misses, client_mode, stopped) {
                WatchStep::Clear => misses = 0,
                WatchStep::Count => misses += 1,
                WatchStep::Recycle => {
                    misses = 0;
                    recycle(&manager);
                }
            }
        }
    });
}

/// One recycle pass: terminate a live-but-unresponsive child (or note none
/// was held), then respawn through the ordinary supervision path so the
/// spawn breaker, stale-PID cleanup, and readiness poll all apply. Re-checks
/// `stopped` between the kill and the respawn so an app quit racing this
/// pass never leaves a fresh child behind teardown.
fn recycle(manager: &GatewayManager) {
    if manager.stopped.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    // Capture the wedged child's stacks BEFORE the kill: the blocked-thread
    // evidence is the only way to name the lock a runtime-wide hang sits on,
    // and it disappears with the process. Best-effort and bounded — a capture
    // failure must never block the recycle itself.
    if let Some(pid) = manager.supervised_child_pid() {
        capture_wedged_child_sample(pid, &manager.config_dir);
    }
    let had_child = manager.recycle_unresponsive_child();
    if manager.stopped.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    crate::diagnostics::shell_log(&format!(
        "gateway.watch: no answer on 127.0.0.1:{} after {WATCH_MISS_BUDGET} probes — {}",
        manager.port,
        if had_child {
            "terminated the unresponsive child, respawning"
        } else {
            "no child held, respawning"
        }
    ));
    match manager.ensure_available("127.0.0.1", manager.port) {
        Ok(()) => {
            crate::diagnostics::shell_log("gateway.watch: gateway recovered after recycle");
        }
        Err(error) => {
            crate::diagnostics::shell_log(&format!(
                "gateway.watch: respawn attempt failed: {error}"
            ));
        }
    }
}

/// How long `sample` observes the wedged process. Two seconds is enough for
/// the sampler to walk every thread's stack at least once while keeping the
/// recycle's total delay small.
#[cfg(target_os = "macos")]
const SAMPLE_DURATION_SECS: u64 = 2;

/// Ceiling on the whole capture — the sampler finishing late (a busy machine)
/// must not stall the respawn past it.
#[cfg(target_os = "macos")]
const SAMPLE_WAIT_CEILING: Duration = Duration::from_secs(15);

/// The capture file a wedged child's stacks land in, beside `gateway.log`:
/// `gateway-hang-<unix-millis>.txt`.
#[cfg(target_os = "macos")]
fn hang_sample_path(config_dir: &std::path::Path) -> std::path::PathBuf {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_millis())
        .unwrap_or_default();
    config_dir.join(format!("gateway-hang-{millis}.txt"))
}

/// Capture a wedged child's thread stacks before it is terminated. macOS
/// only (`/usr/bin/sample`); elsewhere a logged no-op so the recycle path
/// stays platform-uniform. Runs on the watch's daemon thread, so blocking
/// here is free; every failure degrades to a `shell.log` line. The wait is
/// ceiling-bounded — a sampler slow on a busy machine is left to finish on
/// its own (its file lands late) rather than stalling the recycle.
#[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
fn capture_wedged_child_sample(pid: u32, config_dir: &std::path::Path) {
    #[cfg(target_os = "macos")]
    {
        let output = hang_sample_path(config_dir);
        let mut sampler = match std::process::Command::new("/usr/bin/sample")
            .arg(pid.to_string())
            .arg(SAMPLE_DURATION_SECS.to_string())
            .arg("-file")
            .arg(&output)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            Ok(sampler) => sampler,
            Err(error) => {
                crate::diagnostics::shell_log(&format!(
                    "gateway.watch: stack capture failed to spawn for pid {pid}: \
                     {error} — recycling without it"
                ));
                return;
            }
        };
        let deadline = std::time::Instant::now() + SAMPLE_WAIT_CEILING;
        loop {
            match sampler.try_wait() {
                Ok(Some(exit)) if exit.success() => {
                    crate::diagnostics::shell_log(&format!(
                        "gateway.watch: wedged child stacks captured to {} (pid {pid})",
                        output.display()
                    ));
                    break;
                }
                Ok(Some(exit)) => {
                    crate::diagnostics::shell_log(&format!(
                        "gateway.watch: stack capture exited {exit} for pid {pid} \
                         — recycling without it"
                    ));
                    break;
                }
                Ok(None) if std::time::Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(200));
                }
                Ok(None) => {
                    crate::diagnostics::shell_log(&format!(
                        "gateway.watch: stack capture still running past the ceiling \
                         for pid {pid} — proceeding; the file lands when it exits"
                    ));
                    break;
                }
                Err(error) => {
                    crate::diagnostics::shell_log(&format!(
                        "gateway.watch: stack capture wait failed for pid {pid}: \
                         {error} — recycling without it"
                    ));
                    break;
                }
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        crate::diagnostics::shell_log(&format!(
            "gateway.watch: stack capture unavailable on this platform \
             (pid {pid}) — recycling without it"
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_mode_and_teardown_always_stand_down() {
        // Client mode supervises nothing locally; a stopped app must not
        // respawn a child the exit path just tore down. Both beat a spent
        // miss budget.
        assert_eq!(
            watch_step(false, WATCH_MISS_BUDGET, true, false),
            WatchStep::Clear
        );
        assert_eq!(
            watch_step(false, WATCH_MISS_BUDGET, false, true),
            WatchStep::Clear
        );
    }

    #[test]
    fn a_reachable_gateway_clears_the_streak() {
        assert_eq!(watch_step(true, 0, false, false), WatchStep::Clear);
        assert_eq!(
            watch_step(true, WATCH_MISS_BUDGET, false, false),
            WatchStep::Clear
        );
    }

    #[test]
    fn the_miss_budget_spends_on_the_third_consecutive_miss() {
        // First and second misses count; the third consecutive miss recycles
        // (misses carries the streak BEFORE this tick's increment).
        assert_eq!(watch_step(false, 0, false, false), WatchStep::Count);
        assert_eq!(watch_step(false, 1, false, false), WatchStep::Count);
        assert_eq!(watch_step(false, 2, false, false), WatchStep::Recycle);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_live_process_sample_lands_in_the_config_dir() {
        // The capture's command shape, proven end-to-end against the only
        // process a test can legally sample: this one. The file must land in
        // the config dir and carry stacks (sample's header names the binary).
        let dir = tempfile::tempdir().unwrap();
        capture_wedged_child_sample(std::process::id(), dir.path());
        let written = std::fs::read_dir(dir.path())
            .expect("config dir readable")
            .filter_map(|entry| entry.ok())
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("gateway-hang-")
            })
            .expect("a gateway-hang-*.txt capture file");
        let text = std::fs::read_to_string(written.path()).expect("capture readable");
        assert!(!text.trim().is_empty(), "the capture must hold stacks");
    }
}
