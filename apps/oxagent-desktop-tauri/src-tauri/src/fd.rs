//! Process file-descriptor pressure for the shell: the boot-time soft-limit
//! raise and the open/soft/hard reading behind the fd telemetry.
//!
//! This mirrors the `fd` module in `crates/shared` (`shared::fd`) — same
//! functions, same semantics. The shell is an isolated workspace that
//! deliberately does not depend on the shared crate (its dependency tree is
//! far heavier than this module's `libc`-only footprint), so the mirrored
//! surface is kept intentionally small: raise + read only, no composition or
//! starvation math (those inform gateway load shedding, which the shell does
//! not do). Keep the two in sync when the shared side's mirrored functions
//! change.

/// A point-in-time fd reading for this process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct FdPressure {
    /// Open descriptors in this process.
    pub open: u64,
    /// Soft RLIMIT_NOFILE — the number the kernel actually enforces.
    pub soft: u64,
    /// Hard RLIMIT_NOFILE — the ceiling the soft limit may be raised to.
    pub hard: u64,
}

/// Read the process's fd pressure, or `None` where the platform exposes no
/// way to count descriptors (non-unix targets).
#[cfg(unix)]
pub fn fd_pressure() -> Option<FdPressure> {
    let (soft, hard) = nofile_limits()?;
    let open = count_open_fds()?;
    Some(FdPressure { open, soft, hard })
}

#[cfg(not(unix))]
pub fn fd_pressure() -> Option<FdPressure> {
    None
}

/// Raise the soft RLIMIT_NOFILE to the hard limit — a boot-time best effort
/// so a long-running shell (WebKit host + tokio + PTYs + HTTP pools) is not
/// throttled well below what the kernel would actually permit. Returns
/// `(before, after)` soft limits, or `None` when the platform or the syscall
/// says no (the caller logs and carries on — this must never block a boot).
#[cfg(unix)]
pub fn raise_nofile_to_hard() -> Option<(u64, u64)> {
    let (soft, hard) = nofile_limits()?;
    if soft >= hard {
        return Some((soft, soft));
    }
    let limits = libc::rlimit {
        rlim_cur: hard,
        rlim_max: hard,
    };
    // Setting rlim_max to the existing hard value can never exceed our
    // privilege; a failure is logged by the caller as a skipped raise.
    let raised = unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limits) } == 0;
    let (_, after_hard) = nofile_limits()?;
    if raised {
        Some((soft, after_hard))
    } else {
        None
    }
}

#[cfg(not(unix))]
pub fn raise_nofile_to_hard() -> Option<(u64, u64)> {
    None
}

#[cfg(unix)]
fn nofile_limits() -> Option<(u64, u64)> {
    let mut limits = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    let ok = unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limits) } == 0;
    ok.then_some((limits.rlim_cur, limits.rlim_max))
}

#[cfg(unix)]
fn count_open_fds() -> Option<u64> {
    // /proc/self/fd on Linux, /dev/fd on macOS — both are directory views of
    // this process's descriptor table. The enumeration directory's own fd is
    // open during the walk and closed after; the ±1 is immaterial at the
    // scale these readings inform.
    for dir in ["/proc/self/fd", "/dev/fd"] {
        if let Ok(entries) = std::fs::read_dir(dir) {
            return Some(entries.count() as u64);
        }
    }
    None
}

/// Count the process's SOCKET descriptors — the client-side half of the
/// connection-leak signal (the 2026-09-20 incident: ~150 never-closed
/// shell→gateway sockets the plain fd count couldn't distinguish from pipes
/// and files). The fd telemetry line carries this as `sockets=` so the next
/// regression arrives as a climbing socket curve, not a post-mortem.
#[cfg(unix)]
pub(crate) fn count_socket_fds() -> Option<u64> {
    for dir in ["/proc/self/fd", "/dev/fd"] {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        let mut sockets = 0u64;
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let Ok(fd) = name.parse::<i32>() else {
                continue;
            };
            let mut stat: libc::stat = unsafe { std::mem::zeroed() };
            // A vanished fd (the enumeration directory's own) is simply not a
            // socket — skip rather than fail the whole count.
            if unsafe { libc::fstat(fd, &mut stat) } == 0
                && stat.st_mode & libc::S_IFMT == libc::S_IFSOCK
            {
                sockets += 1;
            }
        }
        return Some(sockets);
    }
    None
}

#[cfg(not(unix))]
pub(crate) fn count_socket_fds() -> Option<u64> {
    None
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    #[cfg(unix)]
    fn fd_pressure_reads_sane_values() {
        let pressure = fd_pressure().expect("unix platforms expose an fd count");
        assert!(pressure.open >= 3, "a running process holds stdio fds");
        assert!(pressure.soft >= 1, "the soft limit must be positive");
        assert!(pressure.hard >= pressure.soft, "hard bounds soft");
    }

    #[test]
    #[cfg(unix)]
    fn raising_the_soft_limit_never_exceeds_the_hard_limit() {
        if let Some((before, after)) = raise_nofile_to_hard() {
            let (_, hard) = nofile_limits().unwrap();
            assert!(after <= hard);
            assert!(after >= before, "a raise only moves the limit up");
        }
        // None (syscall refused) is an acceptable best-effort outcome.
    }
}
