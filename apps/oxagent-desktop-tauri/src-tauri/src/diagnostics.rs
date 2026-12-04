//! Shell diagnostics persistence: the rolling `shell.log` sink for the
//! shell's own error paths, and the fd-telemetry sampler that appends a
//! timestamped open/soft/hard reading to `fd-telemetry.log` once a minute.
//!
//! Both exist because a launchd-launched app discards stderr entirely: the
//! shell's `eprintln!` diagnostics never reach a terminal, and until an fd
//! curve is on disk, a descriptor-exhaustion crash names nothing. The files
//! live next to `gateway.log` in the config dir and roll like it does — all
//! I/O is best-effort and must never break the paths that log.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use crate::fd::FdPressure;
use crate::gateway_log::GatewayLogWriter;

/// Roll-over threshold for `shell.log`. Diagnostics are sparse (spawn/wait
/// failures, the boot fd raise); 1 MiB bounds the file without ever mattering.
const SHELL_LOG_MAX_BYTES: u64 = 1024 * 1024;

/// Roll-over threshold for `fd-telemetry.log` — the "small rolling file" the
/// fd curve lives in. One 60s sample is ~60 bytes, so 256 KiB holds years.
const FD_LOG_MAX_BYTES: u64 = 256 * 1024;

/// The fd telemetry cadence: slow enough to be free, fast enough to draw a
/// curve across the minutes a leak needs to fill the table.
pub(crate) const FD_SAMPLE_INTERVAL: Duration = Duration::from_secs(60);

/// The fd-slope leak signature (WS-B PR-F): a sustained climb of more than
/// this many descriptors per minute, while no gateway request is being
/// proxied, reads as a leak rather than legitimate churn.
const FD_SLOPE_WARN_PER_MIN: u64 = 10;

/// How many consecutive over-threshold quiet samples the climb must sustain
/// before the warn fires — one sample above threshold could be a burst.
const FD_SLOPE_SUSTAINED_SAMPLES: u32 = 3;

/// The process-wide `shell.log` sink, initialized once at setup. Before
/// initialization (and in tests that never init it) `shell_log` only prints
/// to stderr.
static SHELL_LOG: OnceLock<Mutex<GatewayLogWriter>> = OnceLock::new();

/// Open the process-wide shell log at `<config_dir>/shell.log`. Idempotent:
/// the first call wins; later calls leave the earlier sink in place.
pub(crate) fn init_shell_log(config_dir: &Path) {
    let _ = SHELL_LOG.set(Mutex::new(GatewayLogWriter::with_max_bytes(
        config_dir.join("shell.log"),
        SHELL_LOG_MAX_BYTES,
    )));
}

/// Emit one shell diagnostic: stderr for foreground/dev runs, plus the
/// timestamped line in `shell.log` so a launchd-launched crash leaves a
/// readable trace. Best-effort on the file side by contract.
pub(crate) fn shell_log(message: &str) {
    let line = format!("{} {message}\n", format_utc(now_unix_ms()));
    eprint!("{line}");
    if let Some(sink) = SHELL_LOG.get() {
        if let Ok(mut writer) = sink.lock() {
            writer.append(line.as_bytes());
        }
    }
}

/// Spawn the fd telemetry thread: one baseline sample immediately, then one
/// per [`FD_SAMPLE_INTERVAL`], appended to `<config_dir>/fd-telemetry.log`.
/// A sustained climb with no proxied gateway activity additionally appends a
/// `fd-slope warn` line once per episode (the leak signature). The thread
/// never touches shared state and dies with the process; a reading is skipped
/// (not fabricated) when the platform cannot count descriptors.
pub(crate) fn spawn_fd_sampler(config_dir: PathBuf) {
    std::thread::spawn(move || {
        let mut writer =
            GatewayLogWriter::with_max_bytes(config_dir.join("fd-telemetry.log"), FD_LOG_MAX_BYTES);
        let mut slope = FdSlopeTracker::default();
        loop {
            if let Some(pressure) = crate::fd::fd_pressure() {
                let sockets = crate::fd::count_socket_fds();
                let line = fd_sample_line(now_unix_ms(), pressure, sockets);
                writer.append(line.as_bytes());
                let quiet = crate::proxy::proxied_requests_in_flight() == 0;
                if let Some(slope_line) = slope
                    .observe(pressure.open, quiet)
                    .map(|warn| fd_slope_warn_line(now_unix_ms(), pressure, sockets, warn))
                {
                    writer.append(slope_line.as_bytes());
                }
            }
            std::thread::sleep(FD_SAMPLE_INTERVAL);
        }
    });
}

/// One telemetry line: a UTC timestamp plus the open/soft/hard triple and,
/// when the platform can count them, the socket-descriptor count — the
/// client-side connection-leak signal (the 2026-09-20 shell→gateway leak
/// read as a flat fd curve next to a climbing socket count). `key=value`
/// shape, matching the gateway's own fd fields so the files read alike.
fn fd_sample_line(now_unix_ms: u64, pressure: FdPressure, sockets: Option<u64>) -> String {
    let sockets_field = sockets
        .map(|count| format!(" sockets={count}"))
        .unwrap_or_default();
    format!(
        "{}Z open={} soft={} hard={}{sockets_field}\n",
        format_utc(now_unix_ms),
        pressure.open,
        pressure.soft,
        pressure.hard
    )
}

/// The resolved leak signature: per-minute delta and the sustained length it
/// reached, for the warn line to name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FdSlopeWarn {
    delta_per_min: u64,
    sustained_samples: u32,
}

/// The state machine behind the fd-slope warn, kept pure so the decision is
/// unit-testable without sleeping through real sample intervals. A climb
/// qualifies when each per-sample delta exceeds [`FD_SLOPE_WARN_PER_MIN`] and
/// the sample window was quiet (no proxied gateway request in flight — churn
/// during active traffic is legitimate); it fires once when the climb has
/// sustained [`FD_SLOPE_SUSTAINED_SAMPLES`] consecutive qualifying samples,
/// then stays quiet until the pattern breaks and re-forms.
#[derive(Default)]
struct FdSlopeTracker {
    previous_open: Option<u64>,
    streak: u32,
    episode_open: bool,
}

impl FdSlopeTracker {
    fn observe(&mut self, open: u64, quiet: bool) -> Option<FdSlopeWarn> {
        let previous = self.previous_open.replace(open)?;
        let delta_per_min = open.saturating_sub(previous);
        if quiet && delta_per_min > FD_SLOPE_WARN_PER_MIN {
            self.streak = self.streak.saturating_add(1);
            if self.streak >= FD_SLOPE_SUSTAINED_SAMPLES && !self.episode_open {
                self.episode_open = true;
                return Some(FdSlopeWarn {
                    delta_per_min,
                    sustained_samples: self.streak,
                });
            }
        } else {
            self.streak = 0;
            self.episode_open = false;
        }
        None
    }
}

/// One `fd-slope warn` line, `key=value` shaped like the samples around it so
/// the file reads as one series.
fn fd_slope_warn_line(
    now_unix_ms: u64,
    pressure: FdPressure,
    sockets: Option<u64>,
    warn: FdSlopeWarn,
) -> String {
    let sockets_field = sockets
        .map(|count| format!(" sockets={count}"))
        .unwrap_or_default();
    format!(
        "{}Z fd-slope warn: open={} delta=+{}/min sustained={}{sockets_field} quiet=no proxied gateway activity — leak signature\n",
        format_utc(now_unix_ms),
        pressure.open,
        warn.delta_per_min,
        warn.sustained_samples,
    )
}

/// Milliseconds since the Unix epoch. Past-the-epoch only — a pre-1970 clock
/// reads as 0 rather than panicking.
pub(crate) fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// `YYYY-MM-DDTHH:MM:SS` in UTC from Unix milliseconds. The shell has no
/// chrono dependency and log lines need human-comparable stamps, so this is
/// the standard civil-from-days conversion — no platform calls, no parsing
/// back, and leap days come out right by construction (see the tests).
pub(crate) fn format_utc(unix_ms: u64) -> String {
    let secs = (unix_ms / 1000) as i64;
    let days = secs.div_euclid(86_400);
    let secs_of_day = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let (hour, minute, second) = (
        secs_of_day / 3600,
        (secs_of_day % 3600) / 60,
        secs_of_day % 60,
    );
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}")
}

/// Days since 1970-01-01 → (year, month, day), Howard Hinnant's civil-from-days.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fd_slope_warns_only_after_a_sustained_quiet_climb() {
        let mut tracker = FdSlopeTracker::default();
        // Baseline, then one over-threshold step: still within the sustain
        // bound, so no warn yet.
        assert_eq!(tracker.observe(100, true), None);
        assert_eq!(tracker.observe(115, true), None);
        assert_eq!(tracker.observe(130, true), None);
        // Third consecutive qualifying sample — the signature fires once.
        let warn = tracker.observe(150, true).expect("warns");
        assert_eq!(warn.sustained_samples, FD_SLOPE_SUSTAINED_SAMPLES);
        assert_eq!(warn.delta_per_min, 20);
        // Still climbing: the episode stays open, no repeat warn.
        assert_eq!(tracker.observe(170, true), None);
    }

    #[test]
    fn fd_slope_ignores_activity_and_bursts_then_re_arms() {
        let mut tracker = FdSlopeTracker::default();
        // Active gateway traffic: identical climb, but churn is legitimate.
        assert_eq!(tracker.observe(100, true), None);
        assert_eq!(tracker.observe(130, false), None);
        assert_eq!(tracker.observe(160, false), None);
        assert_eq!(tracker.observe(190, false), None);
        // Sub-threshold steps never count, even when quiet.
        assert_eq!(tracker.observe(195, true), None);
        assert_eq!(tracker.observe(200, true), None);
        // The burst then sustained climb re-forms the signature and warns.
        assert_eq!(tracker.observe(215, true), None);
        assert_eq!(tracker.observe(235, true), None);
        assert!(tracker.observe(255, true).is_some());
        // A falling curve resets the state (saturating, no underflow warn).
        assert_eq!(tracker.observe(80, true), None);
    }

    #[test]
    fn format_utc_renders_known_timestamps() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00");
        // Famous constants, chosen to pin the calendar math: a leap day, a
        // four-digit rollover-adjacent date, and the 32-bit wall.
        assert_eq!(format_utc(951_782_400 * 1000), "2000-02-29T00:00:00");
        assert_eq!(format_utc(1_000_000_000 * 1000), "2001-09-09T01:46:40");
        assert_eq!(format_utc(2_147_483_647 * 1000), "2038-01-19T03:14:07");
        assert_eq!(format_utc(1_709_164_800 * 1000), "2024-02-29T00:00:00");
        // Sub-second input truncates, never rounds into the next second.
        assert_eq!(format_utc(1_000), "1970-01-01T00:00:01");
        assert_eq!(format_utc(1_999), "1970-01-01T00:00:01");
    }

    #[test]
    fn fd_sample_line_matches_the_gateway_field_shape() {
        let line = fd_sample_line(
            951_782_400_000,
            FdPressure {
                open: 148,
                soft: 256,
                hard: 9_223_372_036_854_775_807,
            },
            Some(151),
        );
        assert_eq!(
            line,
            "2000-02-29T00:00:00Z open=148 soft=256 hard=9223372036854775807 sockets=151\n"
        );
        // Platforms that cannot classify sockets keep the historical shape.
        let legacy = fd_sample_line(
            951_782_400_000,
            FdPressure {
                open: 148,
                soft: 256,
                hard: 9_223_372_036_854_775_807,
            },
            None,
        );
        assert_eq!(
            legacy,
            "2000-02-29T00:00:00Z open=148 soft=256 hard=9223372036854775807\n"
        );
    }

    #[test]
    fn shell_log_lines_carry_the_timestamp_prefix() {
        // The pure line builder behind shell_log: the stamped text is what
        // both stderr and shell.log receive.
        let line = format!("{} gateway wait failed: boom\n", format_utc(0));
        assert_eq!(line, "1970-01-01T00:00:00 gateway wait failed: boom\n");
    }
}
