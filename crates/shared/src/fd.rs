//! Process file-descriptor pressure — the EMFILE guard rail.
//!
//! A long-lived gateway is fd-starved not by design but by leak classes:
//! children that outlive their tool call holding pipes, unbounded session
//! streams, run relaunches stacking on a dying process. Past that ceiling the
//! gateway spins on `accept error: Too many open files` every second with the
//! r2d2 pool unable to open the database — total lockup. This
//! module is the observability (count + limits) and the two levers (raise the
//! soft limit at boot; let supervisors shed load before the kernel refuses)
//! that keep fd exhaustion survivable.

/// A point-in-time fd reading for this process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FdPressure {
    /// Open descriptors in this process.
    pub open: u64,
    /// Soft RLIMIT_NOFILE — the number the kernel actually enforces.
    pub soft: u64,
    /// Hard RLIMIT_NOFILE — the ceiling the soft limit may be raised to.
    pub hard: u64,
}

/// `libc::RLIM_INFINITY` — the getrlimit reading when no finite soft limit is
/// set. Kept local so the platform-independent math below never needs libc.
const RLIM_INFINITY: u64 = u64::MAX;

/// The reference ceiling for starvation math when the soft limit reads as
/// unlimited and the platform exposes no kernel ceiling: the classic
/// per-process default. A shed line at 85% of this is conservative — it can
/// only shed earlier than necessary, never too late.
const FALLBACK_FD_CEILING: u64 = 10_240;

impl FdPressure {
    /// Fraction of the enforced limit in use, in `[0, ∞)` (the count can
    /// nominally exceed the soft limit between readings).
    ///
    /// An unlimited soft reading must measure against a finite reference or
    /// the starvation math reads ~0 forever and load shedding can never fire.
    /// After the boot-time raise stores RLIM_INFINITY (the common macOS
    /// posture), the kernel actually enforces its per-process ceiling, so
    /// that ceiling stands in for the soft limit.
    pub fn usage(&self) -> f64 {
        if self.soft == 0 {
            return 0.0;
        }
        let enforced = if self.soft == RLIM_INFINITY {
            kernel_fd_ceiling().unwrap_or(FALLBACK_FD_CEILING)
        } else {
            self.soft
        };
        self.open as f64 / enforced as f64
    }
}

/// The kernel's real per-process descriptor ceiling: `kern.maxfilesperproc`
/// on macOS, `fs/nr_open` on Linux. `None` where the platform exposes
/// neither — the caller falls back to [`FALLBACK_FD_CEILING`].
#[cfg(unix)]
fn kernel_fd_ceiling() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        let mut value: libc::c_int = 0;
        let mut size = std::mem::size_of::<libc::c_int>();
        let name = b"kern.maxfilesperproc\0";
        // A plain scalar sysctl read; both buffers outlive the call.
        let ok = unsafe {
            libc::sysctlbyname(
                name.as_ptr().cast::<libc::c_char>(),
                (&mut value as *mut libc::c_int).cast::<libc::c_void>(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        } == 0;
        (ok && value > 0).then_some(value as u64)
    }
    #[cfg(not(target_os = "macos"))]
    {
        std::fs::read_to_string("/proc/sys/fs/nr_open")
            .ok()
            .and_then(|text| text.trim().parse::<u64>().ok())
    }
}

#[cfg(not(unix))]
fn kernel_fd_ceiling() -> Option<u64> {
    None
}

/// The fraction of the enforced limit at which a supervisor must stop adding
/// work. Below it the gateway keeps running; at or above it, run relaunches
/// and continuations shed load — the EMFILE load-shedding rule. The enforced
/// limit is the soft limit, or the kernel's per-process ceiling when the
/// soft limit reads as unlimited.
pub const FD_STARVED_USAGE: f64 = 0.85;

/// Whether the process is too fd-starved to safely take on new work (new
/// runs, new continuations, new child processes).
pub fn is_fd_starved(pressure: &FdPressure) -> bool {
    pressure.usage() >= FD_STARVED_USAGE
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
/// so a busy gateway is not throttled well below what the kernel would
/// actually permit. Returns `(before, after)` soft limits, or `None` when
/// the platform or the syscall says no (the caller logs and carries on —
/// this must never block a boot).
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

/// What the open descriptors ARE, not just how many. The growth warning fires
/// on a per-run delta; without a breakdown the operator still cannot say
/// whether the climb was children (pipes), client streams (sockets), or
/// retained files — so a recurrence required an external `lsof` capture
/// against a process that was often already gone. Classification is
/// in-process `fstat` over the same descriptor-table walk
/// [`count_open_fds`] uses: no child processes, no new descriptors held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FdComposition {
    /// Regular files (including SQLite db/wal/shm and spool files).
    pub files: u64,
    /// Pipes and FIFOs — child stdin/stdout/stderr and tokio IO drivers.
    pub pipes: u64,
    /// Sockets — listener, accepted client connections, outbound provider
    /// streams, loopback client sockets.
    pub sockets: u64,
    /// Character devices (macOS stdio, /dev/null, ttys).
    pub char_devices: u64,
    /// Everything else: kqueues/epolls, eventfds, directories, and any type
    /// `fstat` cannot classify. A rise here points at IO-driver or watcher
    /// retention rather than data holders.
    pub other: u64,
}

impl FdComposition {
    /// Sum of all classes — the total the composition was taken over.
    pub fn total(&self) -> u64 {
        self.files + self.pipes + self.sockets + self.char_devices + self.other
    }

    /// Per-class growth of `later` over `self` (saturating — only positive
    /// movement is a holder; shrinking classes cannot attribute a leak).
    pub fn growth_since(&self, later: &FdComposition) -> FdGrowth {
        FdGrowth {
            files: later.files.saturating_sub(self.files),
            pipes: later.pipes.saturating_sub(self.pipes),
            sockets: later.sockets.saturating_sub(self.sockets),
            char_devices: later.char_devices.saturating_sub(self.char_devices),
            other: later.other.saturating_sub(self.other),
        }
    }

    /// Render as a compact `key=value` list for log fields, largest class
    /// first so the dominant holder reads first.
    pub fn render(&self) -> String {
        let mut classes = [
            ("sockets", self.sockets),
            ("files", self.files),
            ("pipes", self.pipes),
            ("other", self.other),
            ("chr", self.char_devices),
        ];
        classes.sort_by_key(|class| std::cmp::Reverse(class.1));
        let body = classes
            .iter()
            .filter(|(_, count)| *count > 0)
            .map(|(name, count)| format!("{name}={count}"))
            .collect::<Vec<_>>()
            .join(" ");
        if body.is_empty() {
            "unknown".to_string()
        } else {
            body
        }
    }
}

/// Per-class descriptor growth between two [`FdComposition`] readings — the
/// attribution half of the leak warning: `pipes` points at child processes,
/// `sockets` at client/provider streams, `files` at data holders, `other` at
/// IO drivers and watchers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FdGrowth {
    pub files: u64,
    pub pipes: u64,
    pub sockets: u64,
    pub char_devices: u64,
    pub other: u64,
}

impl FdGrowth {
    /// Largest class first; a no-growth reading renders as `none`.
    pub fn render(&self) -> String {
        let mut classes = [
            ("sockets", self.sockets),
            ("files", self.files),
            ("pipes", self.pipes),
            ("other", self.other),
            ("chr", self.char_devices),
        ];
        classes.sort_by_key(|class| std::cmp::Reverse(class.1));
        let body = classes
            .iter()
            .filter(|(_, count)| *count > 0)
            .map(|(name, count)| format!("{name}+{count}"))
            .collect::<Vec<_>>()
            .join(" ");
        if body.is_empty() {
            "none".to_string()
        } else {
            body
        }
    }
}

/// Classify the process's open descriptors. `None` where the platform
/// exposes no descriptor table to walk or `fstat` is unavailable.
#[cfg(unix)]
pub fn fd_composition() -> Option<FdComposition> {
    let dir = ["/proc/self/fd", "/dev/fd"]
        .into_iter()
        .find(|dir| std::fs::read_dir(dir).is_ok())?;
    let mut composition = FdComposition::default();
    for entry in std::fs::read_dir(dir).ok()? {
        let Ok(entry) = entry else { continue };
        // Reopen-free classification: the entry NAME is the descriptor
        // number in this process's own table. Stat it via the number —
        // opening the path (as /dev/fd entries require on macOS) would add
        // and remove fds mid-walk and double-count.
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Ok(fd) = name.parse::<i32>() else {
            continue;
        };
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(fd, &mut stat) } != 0 {
            // Vanished mid-walk (the directory fd itself) — not a class.
            continue;
        }
        match stat.st_mode & libc::S_IFMT {
            libc::S_IFREG => composition.files += 1,
            libc::S_IFIFO => composition.pipes += 1,
            libc::S_IFSOCK => composition.sockets += 1,
            libc::S_IFCHR => composition.char_devices += 1,
            // Kqueues/epolls, eventfds, directories, unclassifiable types.
            _ => composition.other += 1,
        }
    }
    Some(composition)
}

#[cfg(not(unix))]
pub fn fd_composition() -> Option<FdComposition> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reconciliation attempts before declaring the classification broken.
    /// The reconciliation test is unix-only; Windows has no fd table.
    #[cfg(unix)]
    const FD_RECONCILE_ATTEMPTS: u32 = 64;

    #[test]
    #[cfg(unix)]
    fn fd_pressure_reads_sane_values() {
        let pressure = fd_pressure().expect("unix platforms expose an fd count");
        assert!(pressure.open >= 3, "a running process holds stdio fds");
        assert!(pressure.soft >= 1, "the soft limit must be positive");
        assert!(pressure.hard >= pressure.soft, "hard bounds soft");
        assert!(pressure.usage() > 0.0);
    }

    #[test]
    #[cfg(unix)]
    fn fd_composition_accounts_for_every_descriptor() {
        // Every descriptor the table shows must land in exactly one class: the
        // composition total must reconcile with the plain count. Both are
        // walks of the same table and neither is atomic — sibling tests in this
        // binary open and close descriptors on their own threads throughout, so
        // a count taken after the walk reads short by whatever a sibling opened
        // and closed in between (observed live: a composition of 16 against a
        // later count of 14 with the two counts agreeing, which no fixed
        // tolerance absorbs).
        //
        // The reconciliation is therefore retried until it lands in a window
        // the counts agree on: the walk is bracketed by a count on each side,
        // and the composition must sit within ±1 of both readings (the slack
        // is the enumeration directory's own descriptor). A classification
        // that drops or double-counts entries is systematic and cannot pass
        // any window; only churn is transient.
        let mut quiet_attempts = 0u32;
        let mut widest_churn = 0u64;
        let mut missed = Vec::new();
        for _ in 0..FD_RECONCILE_ATTEMPTS {
            let before = fd_pressure().expect("fd count available").open;
            let composition = fd_composition().expect("unix platforms expose an fd table");
            let after = fd_pressure().expect("fd count available").open;
            let total = composition.total();
            let low = before.min(after);
            let high = before.max(after);
            widest_churn = widest_churn.max(after.abs_diff(before));
            if high - low > 1 {
                continue;
            }
            quiet_attempts += 1;
            if total + 1 >= low && total <= high + 1 {
                // A live process holds stdio: character devices on macOS, and
                // at least one class must be non-empty regardless of platform.
                assert!(total >= 3);
                return;
            }
            missed.push(format!("total {total} vs counts {before}/{after}"));
        }
        panic!(
            "composition never reconciled in {FD_RECONCILE_ATTEMPTS} attempts ({quiet_attempts} quiet, widest churn {widest_churn}): {}",
            missed.join("; ")
        );
    }

    #[test]
    fn growth_render_names_the_climbing_classes() {
        let start = FdComposition {
            files: 10,
            sockets: 12,
            pipes: 4,
            char_devices: 1,
            other: 4,
        };
        let end = FdComposition {
            files: 10,
            sockets: 200,
            pipes: 4,
            char_devices: 1,
            other: 9,
        };
        assert_eq!(start.growth_since(&end).render(), "sockets+188 other+5");
        // No movement renders as `none`, and shrinking classes cannot
        // produce negative growth.
        assert_eq!(start.growth_since(&start).render(), "none");
    }

    #[test]
    fn composition_render_orders_largest_class_first() {
        let composition = FdComposition {
            files: 4,
            sockets: 12,
            pipes: 2,
            char_devices: 0,
            other: 5,
        };
        let rendered = composition.render();
        assert_eq!(rendered, "sockets=12 other=5 files=4 pipes=2");
        assert_eq!(composition.total(), 23);
        // All-zero must not render an empty string.
        assert_eq!(FdComposition::default().render(), "unknown");
    }

    #[test]
    fn starvation_threshold_is_fractional() {
        let snug = FdPressure {
            open: 849,
            soft: 1_000,
            hard: 2_000,
        };
        let starved = FdPressure {
            open: 850,
            soft: 1_000,
            hard: 2_000,
        };
        assert!(!is_fd_starved(&snug));
        assert!(is_fd_starved(&starved));
        // A zero soft limit must read as safe, never as infinitely starved.
        let unlimited = FdPressure {
            open: 1_000,
            soft: 0,
            hard: 0,
        };
        assert!(!is_fd_starved(&unlimited));
    }

    #[test]
    fn unlimited_soft_measures_against_a_finite_reference() {
        let reference = kernel_fd_ceiling().unwrap_or(FALLBACK_FD_CEILING);
        let at_ceiling = FdPressure {
            open: reference,
            soft: RLIM_INFINITY,
            hard: RLIM_INFINITY,
        };
        assert!(
            is_fd_starved(&at_ceiling),
            "the kernel's own ceiling must read as starved — {reference} open"
        );
        let half = FdPressure {
            open: reference / 2,
            soft: RLIM_INFINITY,
            hard: RLIM_INFINITY,
        };
        assert!(!is_fd_starved(&half));
        // A finite soft limit is honored as-is; the reference only stands in
        // for RLIM_INFINITY.
        let finite = FdPressure {
            open: 900,
            soft: 1_000,
            hard: 2_000,
        };
        assert_eq!(finite.usage(), 0.9);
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
